use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bundle_size_core::PackageQuery;
use tower_lsp_server::Client;
use tower_lsp_server::ls_types::MessageType;

use crate::bundlephobia::{Bundlephobia, FetchError};
use crate::disk_cache::{DiskCache, DiskCacheError};
use crate::limiter::RateLimiter;
use crate::lock::lock;

const MAX_CONCURRENT_REQUESTS: usize = 4;
const MAX_REQUESTS_PER_WINDOW: usize = 100;
const REQUEST_WINDOW: Duration = Duration::from_secs(300);

/// What the session knows about one query.
enum SizeState {
    Pending,
    Known(u64),
    /// The API has no size for this query (a 4xx answer other than 408 and
    /// 429, see [`FetchError::Unavailable`]). Kept in memory only: the session
    /// does not ask again, a restart does.
    Unavailable,
}

/// Where the `workspace/inlayHint/refresh` requests stand. A refresh sent
/// after a size became known shows it, so requests that come in while one is
/// in flight need only one more refresh between them.
enum RefreshState {
    Idle,
    InFlight,
    FollowUpDue,
}

impl RefreshState {
    /// Notes that a refresh is wanted; `true` when the caller must send it
    /// because none is in flight.
    fn request(&mut self) -> bool {
        match self {
            RefreshState::Idle => {
                *self = RefreshState::InFlight;
                true
            }
            RefreshState::InFlight | RefreshState::FollowUpDue => {
                *self = RefreshState::FollowUpDue;
                false
            }
        }
    }

    /// Notes that the refresh in flight has been answered; `true` when
    /// another was requested meanwhile and the caller must send it now.
    fn complete(&mut self) -> bool {
        match self {
            RefreshState::FollowUpDue => {
                *self = RefreshState::InFlight;
                true
            }
            RefreshState::Idle | RefreshState::InFlight => {
                *self = RefreshState::Idle;
                false
            }
        }
    }
}

/// Session state of every query: starts fetches and tells the client to
/// refresh its hints when a size arrives or a document asks for known sizes.
pub(crate) struct Sizes {
    states: Mutex<HashMap<PackageQuery, SizeState>>,
    refresh: Mutex<RefreshState>,
    bundlephobia: Bundlephobia,
    limiter: RateLimiter,
    disk_cache: Option<DiskCache>,
    client: Client,
    refresh_supported: AtomicBool,
}

impl Sizes {
    pub(crate) fn new(
        client: Client,
        bundlephobia: Bundlephobia,
        disk_cache: Option<DiskCache>,
    ) -> Sizes {
        Sizes {
            states: Mutex::new(HashMap::new()),
            refresh: Mutex::new(RefreshState::Idle),
            bundlephobia,
            limiter: RateLimiter::new(
                MAX_CONCURRENT_REQUESTS,
                MAX_REQUESTS_PER_WINDOW,
                REQUEST_WINDOW,
            ),
            disk_cache,
            client,
            refresh_supported: AtomicBool::new(false),
        }
    }

    /// Records whether the client accepts `workspace/inlayHint/refresh`
    /// requests; until told otherwise, it does not.
    pub(crate) fn set_refresh_supported(&self, supported: bool) {
        self.refresh_supported.store(supported, Ordering::Relaxed);
    }

    /// The gzip size in bytes, if it has been fetched.
    pub(crate) fn gzip(&self, query: &PackageQuery) -> Option<u64> {
        match lock(&self.states).get(query) {
            Some(SizeState::Known(bytes)) => Some(*bytes),
            Some(SizeState::Pending | SizeState::Unavailable) | None => None,
        }
    }

    /// Starts a background fetch for each query the session has no state for: not
    /// requested yet, or failed transiently. If any query already has its size,
    /// also asks the client to refresh its hints: the document may now point at
    /// sizes the client has not drawn yet, such as a spec reverted to a version
    /// fetched earlier, and no fetch will finish to trigger that refresh.
    pub(crate) fn request(self: &Arc<Self>, queries: impl IntoIterator<Item = PackageQuery>) {
        let mut fresh = Vec::new();
        let mut any_known = false;
        {
            let mut states = lock(&self.states);
            for query in queries {
                if let Some(state) = states.get(&query) {
                    any_known |= matches!(state, SizeState::Known(_));
                } else {
                    states.insert(query.clone(), SizeState::Pending);
                    fresh.push(query);
                }
            }
        }
        for query in fresh {
            let sizes = Arc::clone(self);
            tokio::spawn(async move { sizes.fetch(query).await });
        }
        if any_known && self.refresh_supported.load(Ordering::Relaxed) {
            let sizes = Arc::clone(self);
            tokio::spawn(async move { sizes.refresh_hints().await });
        }
    }

    /// Looks the query up on disk and, failing that, asks the API. A size from
    /// the API is stored on disk before it becomes visible, so any size a
    /// client has seen is already kept for the next session. Only a request
    /// to the API counts against the rate limit; a size read from disk does
    /// not.
    async fn fetch(&self, query: PackageQuery) {
        if let Some(bytes) = self.read_from_disk(&query).await {
            self.publish(query, bytes).await;
            return;
        }
        match self.request_size(&query).await {
            Ok(bytes) => {
                self.write_to_disk(&query, bytes).await;
                self.publish(query, bytes).await;
            }
            Err(err) => {
                let message = format!("{query}: {err}");
                self.record_failure(query, &err);
                self.client.log_message(MessageType::LOG, message).await;
            }
        }
    }

    /// Asks the API for the size once the rate limiter allows a request. If
    /// the API says it is limiting the request rate, every request that has
    /// not started yet is paused for as long as it asks. The pause is set
    /// before the permit is released, so no waiting request slips through.
    async fn request_size(&self, query: &PackageQuery) -> Result<u64, FetchError> {
        let _permit = self.limiter.acquire().await;
        let result = self.bundlephobia.gzip_size(query).await;
        if let Err(FetchError::RateLimited { retry_after, .. }) = &result {
            self.limiter.pause_for(*retry_after);
        }
        result
    }

    async fn publish(&self, query: PackageQuery, bytes: u64) {
        self.set(query, SizeState::Known(bytes));
        self.refresh_hints().await;
    }

    /// The size kept on disk for `query`. A failure is logged and counts as a
    /// missing entry.
    async fn read_from_disk(&self, query: &PackageQuery) -> Option<u64> {
        let disk_cache = self.disk_cache.as_ref()?;
        match disk_cache.read(query).await {
            Ok(bytes) => bytes,
            Err(err) => {
                self.log_disk_cache_failure(query, &err).await;
                None
            }
        }
    }

    /// Keeps `bytes` on disk for later sessions. A failure is logged and
    /// otherwise ignored.
    async fn write_to_disk(&self, query: &PackageQuery, bytes: u64) {
        let Some(disk_cache) = self.disk_cache.as_ref() else {
            return;
        };
        if let Err(err) = disk_cache.write(query, bytes).await {
            self.log_disk_cache_failure(query, &err).await;
        }
    }

    async fn log_disk_cache_failure(&self, query: &PackageQuery, err: &DiskCacheError) {
        self.client
            .log_message(MessageType::LOG, format!("{query}: {err}"))
            .await;
    }

    /// Remembers only failures that would repeat; a transient one leaves the
    /// query without state so that the next open or save tries it again.
    fn record_failure(&self, query: PackageQuery, err: &FetchError) {
        match err {
            FetchError::Unavailable { .. } => self.set(query, SizeState::Unavailable),
            FetchError::RetryableStatus { .. }
            | FetchError::RateLimited { .. }
            | FetchError::Request(_)
            | FetchError::InvalidResponse
            | FetchError::ClientUnavailable(_) => self.forget(&query),
        }
    }

    fn set(&self, query: PackageQuery, state: SizeState) {
        lock(&self.states).insert(query, state);
    }

    fn forget(&self, query: &PackageQuery) {
        lock(&self.states).remove(query);
    }

    /// Asks the client to refresh its hints, unless it does not support that.
    /// At most one request is in flight at a time: when one already is, this
    /// returns at once and that request's sender sends one more after the
    /// answer, so the final state is always followed by a refresh without a
    /// burst of requests in between.
    async fn refresh_hints(&self) {
        if !self.refresh_supported.load(Ordering::Relaxed) {
            return;
        }
        if !lock(&self.refresh).request() {
            return;
        }
        loop {
            self.send_refresh().await;
            if !lock(&self.refresh).complete() {
                return;
            }
        }
    }

    async fn send_refresh(&self) {
        if let Err(err) = self.client.inlay_hint_refresh().await {
            self.client
                .log_message(
                    MessageType::LOG,
                    format!("inlay hint refresh failed: {err}"),
                )
                .await;
        }
    }
}
