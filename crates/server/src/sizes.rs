use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use bundle_size_core::PackageQuery;
use tower_lsp_server::Client;
use tower_lsp_server::ls_types::MessageType;

use crate::bundlephobia::Bundlephobia;

/// What the session knows about one query.
enum SizeState {
    Pending,
    Known(u64),
    /// The fetch failed; the session does not try that query again.
    Unavailable,
}

/// Session state of every query: starts fetches and tells the client to
/// refresh its hints when a size arrives.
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

    /// Starts a background fetch for each query the session has not seen yet.
    pub(crate) fn request(self: &Arc<Self>, queries: impl IntoIterator<Item = PackageQuery>) {
        let mut fresh = Vec::new();
        {
            let mut states = self.states.lock().expect("sizes lock");
            for query in queries {
                if let Entry::Vacant(slot) = states.entry(query.clone()) {
                    slot.insert(SizeState::Pending);
                    fresh.push(query);
                }
            }
        }
        for query in fresh {
            let sizes = Arc::clone(self);
            tokio::spawn(async move { sizes.fetch(query).await });
        }
    }

    async fn fetch(&self, query: PackageQuery) {
        match self.bundlephobia.gzip_size(&query).await {
            Ok(bytes) => {
                self.set(query, SizeState::Known(bytes));
                self.refresh_hints().await;
            }
            Err(err) => {
                self.set(query, SizeState::Unavailable);
                self.client
                    .log_message(MessageType::LOG, format!("size unavailable: {err}"))
                    .await;
            }
        }
    }

    fn set(&self, query: PackageQuery, state: SizeState) {
        self.states.lock().expect("sizes lock").insert(query, state);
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
