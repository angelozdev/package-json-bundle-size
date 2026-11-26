use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use bundle_size_core::PackageQuery;
use tower_lsp_server::Client;
use tower_lsp_server::ls_types::MessageType;

use crate::bundlephobia::{Bundlephobia, FetchError};

/// What the session knows about one query.
enum SizeState {
    Pending,
    Known(u64),
    /// The API has no size for this query (a 4xx answer other than 408 and
    /// 429, see [`FetchError::Unavailable`]). Kept in memory only: the session
    /// does not ask again, a restart does.
    Unavailable,
}

/// Session state of every query: starts fetches and tells the client to
/// refresh its hints when a size arrives or a document asks for known sizes.
pub(crate) struct Sizes {
    states: Mutex<HashMap<PackageQuery, SizeState>>,
    bundlephobia: Bundlephobia,
    client: Client,
    refresh_supported: AtomicBool,
}

impl Sizes {
    pub(crate) fn new(client: Client, bundlephobia: Bundlephobia) -> Sizes {
        Sizes {
            states: Mutex::new(HashMap::new()),
            bundlephobia,
            client,
            refresh_supported: AtomicBool::new(false),
        }
    }

    /// Whether the client accepts `workspace/inlayHint/refresh` requests.
    pub(crate) fn set_refresh_supported(&self, supported: bool) {
        self.refresh_supported.store(supported, Ordering::Relaxed);
    }

    /// The gzip size in bytes, if it has been fetched.
    pub(crate) fn gzip(&self, query: &PackageQuery) -> Option<u64> {
        match self.states.lock().expect("sizes lock").get(query) {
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
            let mut states = self.states.lock().expect("sizes lock");
            for query in queries {
                match states.entry(query.clone()) {
                    Entry::Vacant(slot) => {
                        slot.insert(SizeState::Pending);
                        fresh.push(query);
                    }
                    Entry::Occupied(slot) => {
                        any_known |= matches!(slot.get(), SizeState::Known(_));
                    }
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

    async fn fetch(&self, query: PackageQuery) {
        match self.bundlephobia.gzip_size(&query).await {
            Ok(bytes) => {
                self.set(query, SizeState::Known(bytes));
                self.refresh_hints().await;
            }
            Err(err) => {
                let message = format!("{query}: {err}");
                self.record_failure(query, &err);
                self.client.log_message(MessageType::LOG, message).await;
            }
        }
    }

    /// Remembers only failures that would repeat; a transient one leaves the
    /// query without state so that the next open or save tries it again.
    fn record_failure(&self, query: PackageQuery, err: &FetchError) {
        match err {
            FetchError::Unavailable { .. } => self.set(query, SizeState::Unavailable),
            FetchError::RetryableStatus { .. }
            | FetchError::Request(_)
            | FetchError::InvalidResponse => self.forget(&query),
        }
    }

    fn set(&self, query: PackageQuery, state: SizeState) {
        self.states.lock().expect("sizes lock").insert(query, state);
    }

    fn forget(&self, query: &PackageQuery) {
        self.states.lock().expect("sizes lock").remove(query);
    }

    async fn refresh_hints(&self) {
        if !self.refresh_supported.load(Ordering::Relaxed) {
            return;
        }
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
