use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bundle_size_core::PackageQuery;
use tower_lsp_server::Client;
use tower_lsp_server::ls_types::MessageType;

use crate::bundlephobia::{Bundlephobia, FetchError};
use crate::changes::Changes;
use crate::disk_cache::{DiskCache, DiskCacheError};
use crate::limiter::RateLimiter;
use crate::lock::lock;

const MAX_CONCURRENT_REQUESTS: usize = 4;
const MAX_REQUESTS_PER_WINDOW: usize = 100;
const REQUEST_WINDOW: Duration = Duration::from_secs(300);

/// How many times one query is sent while the API keeps answering that it is
/// limiting the request rate. Each retry waits for the pause the API asked
/// for; past this many answers the query is left for the next open or save,
/// so a long throttling period does not keep it retrying forever.
const MAX_ATTEMPTS_WHILE_RATE_LIMITED: usize = 3;

/// What the session knows about one query.
enum SizeState {
    /// A fetch for this query is running or waiting to retry.
    Pending,
    Known(u64),
    /// The API has no size for this query (a 4xx answer other than 408 and
    /// 429, see [`FetchError::Unavailable`]). Kept in memory only: the session
    /// does not ask again, a restart does.
    Unavailable,
}

/// How long to wait for the client to answer a `workspace/inlayHint/refresh`
/// request. Past it the request counts as answered, so that a client that
/// never replies cannot keep every later refresh from being sent.
const REFRESH_REPLY_TIMEOUT: Duration = Duration::from_secs(10);

/// Where the `workspace/inlayHint/refresh` requests stand. A refresh sent
/// after the sizes became known shows them, so requests that come in while
/// one is in flight need only one more refresh between them.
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

/// Session state of every query: starts fetches, signals every change of a
/// query's state, and sends the client's hint refresh requests on behalf of
/// whoever decides when a refresh is due.
pub(crate) struct Sizes {
    states: Mutex<HashMap<PackageQuery, SizeState>>,
    refresh: Mutex<RefreshState>,
    bundlephobia: Bundlephobia,
    limiter: RateLimiter,
    disk_cache: Option<DiskCache>,
    client: Client,
    refresh_supported: AtomicBool,
    changes: Changes,
}

impl Sizes {
    /// No query has a state. `changes` is signalled whenever a query gets a
    /// size, is found to have none, or is forgotten.
    pub(crate) fn new(
        client: Client,
        bundlephobia: Bundlephobia,
        disk_cache: Option<DiskCache>,
        changes: Changes,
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
            changes,
        }
    }

    /// Records whether the client accepts `workspace/inlayHint/refresh`
    /// requests; until told otherwise, it does not.
    pub(crate) fn set_refresh_supported(&self, supported: bool) {
        self.refresh_supported.store(supported, Ordering::Relaxed);
    }

    /// Whether the client accepts `workspace/inlayHint/refresh` requests.
    pub(crate) fn refresh_supported(&self) -> bool {
        self.refresh_supported.load(Ordering::Relaxed)
    }

    /// The gzip size in bytes, if it has been fetched.
    pub(crate) fn gzip(&self, query: &PackageQuery) -> Option<u64> {
        match lock(&self.states).get(query) {
            Some(SizeState::Known(bytes)) => Some(*bytes),
            Some(SizeState::Pending | SizeState::Unavailable) | None => None,
        }
    }

    /// Whether a fetch for the query is running or waiting to retry, so that
    /// its size may still arrive.
    pub(crate) fn is_pending(&self, query: &PackageQuery) -> bool {
        matches!(lock(&self.states).get(query), Some(SizeState::Pending))
    }

    /// Starts a background fetch for each query the session has no state for: not
    /// requested yet, or failed transiently. Each of them is pending from the
    /// moment this returns.
    pub(crate) fn request(self: &Arc<Self>, queries: impl IntoIterator<Item = PackageQuery>) {
        let mut fresh = Vec::new();
        {
            let mut states = lock(&self.states);
            for query in queries {
                if !states.contains_key(&query) {
                    states.insert(query.clone(), SizeState::Pending);
                    fresh.push(query);
                }
            }
        }
        for query in fresh {
            let sizes = Arc::clone(self);
            tokio::spawn(async move { sizes.fetch(query).await });
        }
    }

    /// Looks the query up on disk and, failing that, asks the API. A size from
    /// the API is stored on disk before it becomes visible, so any size a
    /// client has seen is already kept for the next session. Only a request
    /// to the API counts against the rate limit; a size read from disk does
    /// not.
    async fn fetch(&self, query: PackageQuery) {
        if let Some(bytes) = self.read_from_disk(&query).await {
            self.set(query, SizeState::Known(bytes));
            return;
        }
        match self.request_size_retrying_rate_limits(&query).await {
            Ok(bytes) => {
                self.write_to_disk(&query, bytes).await;
                self.set(query, SizeState::Known(bytes));
            }
            Err(err) => {
                let message = format!("{query}: {err}");
                self.record_failure(query, &err);
                self.client.log_message(MessageType::LOG, message).await;
            }
        }
    }

    /// Asks the API for the size and, while it answers that it is limiting
    /// the request rate, asks again once its pause is over, up to
    /// [`MAX_ATTEMPTS_WHILE_RATE_LIMITED`] times in all. The query stays
    /// pending meanwhile, so an open or save does not start a second fetch of
    /// it. Every rate-limited answer that is retried is logged; the last one
    /// is returned like any other failure.
    async fn request_size_retrying_rate_limits(
        &self,
        query: &PackageQuery,
    ) -> Result<u64, FetchError> {
        let mut attempts = 1;
        loop {
            match self.request_size(query).await {
                Err(err @ FetchError::RateLimited { .. })
                    if attempts < MAX_ATTEMPTS_WHILE_RATE_LIMITED =>
                {
                    attempts += 1;
                    self.client
                        .log_message(MessageType::LOG, format!("{query}: {err}"))
                        .await;
                }
                result => return result,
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
        self.changes.signal();
    }

    fn forget(&self, query: &PackageQuery) {
        lock(&self.states).remove(query);
        self.changes.signal();
    }

    /// Asks the client to refresh its hints, unless it does not support that.
    /// At most one request is in flight at a time: when one already is, this
    /// returns at once and that request's sender sends one more after the
    /// answer, so the final state is always followed by a refresh without a
    /// burst of requests in between. A client that has not answered within
    /// [`REFRESH_REPLY_TIMEOUT`] is treated as having answered, and the
    /// timeout is logged.
    pub(crate) async fn refresh_hints(&self) {
        if !self.refresh_supported() {
            return;
        }
        refresh_until_settled(
            &self.refresh,
            REFRESH_REPLY_TIMEOUT,
            || async move {
                self.client
                    .inlay_hint_refresh()
                    .await
                    .map_err(|err| err.to_string())
            },
            |problem| async move { self.client.log_message(MessageType::LOG, problem).await },
        )
        .await;
    }
}

/// Sends a refresh with `send` unless one is already in flight, and keeps
/// sending while requests come in meanwhile; see [`Sizes::refresh_hints`]. A
/// request the client has not answered after `reply_timeout` counts as
/// answered, so that the refreshes after it are not held back. A request that
/// fails, or is not answered in time, is reported to `log`.
async fn refresh_until_settled<Sent, Logged>(
    state: &Mutex<RefreshState>,
    reply_timeout: Duration,
    send: impl Fn() -> Sent,
    log: impl Fn(String) -> Logged,
) where
    Sent: Future<Output = Result<(), String>>,
    Logged: Future<Output = ()>,
{
    if !lock(state).request() {
        return;
    }
    loop {
        match tokio::time::timeout(reply_timeout, send()).await {
            Ok(Ok(())) => {}
            Ok(Err(err)) => log(format!("inlay hint refresh failed: {err}")).await,
            Err(_) => {
                log(format!(
                    "inlay hint refresh not answered within {reply_timeout:?}"
                ))
                .await;
            }
        }
        if !lock(state).complete() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use super::*;

    const REPLY_TIMEOUT: Duration = Duration::from_secs(10);
    const LONG_ENOUGH_TO_SETTLE: Duration = Duration::from_secs(60);

    struct FakeClient {
        unanswered: usize,
        sent: AtomicUsize,
        logs: Mutex<Vec<String>>,
    }

    impl FakeClient {
        fn never_answering_the_first(unanswered: usize) -> FakeClient {
            FakeClient {
                unanswered,
                sent: AtomicUsize::new(0),
                logs: Mutex::new(Vec::new()),
            }
        }

        fn sent(&self) -> usize {
            self.sent.load(Ordering::SeqCst)
        }

        fn logs(&self) -> Vec<String> {
            lock(&self.logs).clone()
        }

        async fn refresh(&self) -> Result<(), String> {
            if self.sent.fetch_add(1, Ordering::SeqCst) < self.unanswered {
                return std::future::pending().await;
            }
            Ok(())
        }

        async fn ask(&self, state: &Mutex<RefreshState>) {
            refresh_until_settled(
                state,
                REPLY_TIMEOUT,
                || self.refresh(),
                |problem| async move { lock(&self.logs).push(problem) },
            )
            .await;
        }
    }

    async fn settles<T>(attempt: impl Future<Output = T>) -> bool {
        tokio::time::timeout(LONG_ENOUGH_TO_SETTLE, attempt)
            .await
            .is_ok()
    }

    #[tokio::test(start_paused = true)]
    async fn follow_up_requested_while_a_refresh_is_unanswered_is_sent_after_the_timeout() {
        let state = Mutex::new(RefreshState::Idle);
        let client = FakeClient::never_answering_the_first(1);

        let settled = settles(async {
            tokio::join!(client.ask(&state), client.ask(&state));
        })
        .await;

        assert!(settled, "the unanswered refresh held the gate forever");
        assert_eq!(client.sent(), 2);
        assert_eq!(
            client.logs(),
            vec![format!(
                "inlay hint refresh not answered within {REPLY_TIMEOUT:?}"
            )]
        );
        assert!(matches!(*lock(&state), RefreshState::Idle));
    }

    #[tokio::test(start_paused = true)]
    async fn refresh_requested_after_an_unanswered_one_timed_out_is_sent() {
        let state = Mutex::new(RefreshState::Idle);
        let client = FakeClient::never_answering_the_first(1);

        let first_settled = settles(client.ask(&state)).await;
        client.ask(&state).await;

        assert!(
            first_settled,
            "the unanswered refresh held the gate forever"
        );
        assert_eq!(client.sent(), 2);
        assert!(matches!(*lock(&state), RefreshState::Idle));
    }
}
