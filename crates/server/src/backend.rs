use std::future::ready;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use bundle_size_core::{LockedVersions, format_size};
use tower_lsp_server::jsonrpc::Result;
use tower_lsp_server::ls_types::{
    DidChangeTextDocumentParams, DidCloseTextDocumentParams, DidOpenTextDocumentParams,
    DidSaveTextDocumentParams, InitializeParams, InitializeResult, InlayHint, InlayHintParams,
    MessageType, OneOf, ServerCapabilities, TextDocumentSyncCapability, TextDocumentSyncKind,
    TextDocumentSyncOptions, Uri,
};
use tower_lsp_server::{Client, LanguageServer};

use crate::Config;
use crate::bundlephobia::Bundlephobia;
use crate::changes::Changes;
use crate::disk_cache::DiskCache;
use crate::documents::{Documents, Refresh, is_package_json};
use crate::settling::{Settling, whole_document};
use crate::sizes::Sizes;

/// The language server: tracks the open `package.json` documents and serves
/// their size hints.
pub(crate) struct Backend {
    client: Client,
    documents: Arc<Documents>,
    sizes: Arc<Sizes>,
    settling: Settling,
    workspace_roots: OnceLock<Arc<[PathBuf]>>,
}

impl Backend {
    pub(crate) fn new(client: Client, config: &Config) -> Backend {
        let changes = Changes::new();
        let documents = Arc::new(Documents::new(changes.clone()));
        let sizes = Arc::new(Sizes::new(
            client.clone(),
            Bundlephobia::new(&config.api_url),
            config.cache_dir.as_deref().map(DiskCache::new),
            changes.clone(),
        ));
        Backend {
            settling: Settling::new(
                Arc::clone(&documents),
                Arc::clone(&sizes),
                changes,
                config.hint_wait,
            ),
            documents,
            sizes,
            client,
            workspace_roots: OnceLock::new(),
        }
    }

    /// Recomputes the queries of a document once its lockfile has been read,
    /// then starts the fetches they need. The sizes know every query before
    /// the document stops counting as computing them, so a request held for
    /// the document never finds a query nobody is fetching yet.
    async fn update_queries(&self, refresh: Refresh) {
        let locked = self.locked_versions(refresh.uri()).await;
        let queries = self.documents.finish_refresh(&refresh, locked.as_ref());
        self.sizes.request(queries);
        self.documents.complete_refresh(&refresh);
    }

    /// Sends one `workspace/inlayHint/refresh` once the document at `uri` has
    /// settled, from a task of its own so that the handler that calls this is
    /// not held. Sizes that arrive after the wait limit are not refreshed;
    /// they show on the next edit, save or reopen. Nothing is sent when the
    /// client does not support refreshing.
    fn refresh_once_settled(&self, uri: Uri) {
        if !self.sizes.refresh_supported() {
            return;
        }
        let settling = self.settling.clone();
        let sizes = Arc::clone(&self.sizes);
        tokio::spawn(async move {
            settling.wait(&uri, &whole_document()).await;
            sizes.refresh_hints().await;
        });
    }

    /// The versions pinned by the lockfile of the package.json at `uri`. A
    /// lockfile that cannot be used is logged, and the package.json is then
    /// measured by its ranges, as if it had none. The lockfile is read on the
    /// blocking pool, not on the async task.
    async fn locked_versions(&self, uri: &Uri) -> Option<LockedVersions> {
        let package_json = local_path(uri)?;
        let roots = self.workspace_roots.get().cloned().unwrap_or_default();
        let loaded =
            tokio::task::spawn_blocking(move || LockedVersions::load(&package_json, &roots)).await;
        let failure = match loaded {
            Ok(Ok(locked)) => return locked,
            Ok(Err(err)) => err.to_string(),
            Err(err) => format!("lookup failed: {err}"),
        };
        self.client
            .log_message(
                MessageType::LOG,
                format!("lockfile {failure}; using version ranges"),
            )
            .await;
        None
    }
}

/// The directories the client says the project lives in: its workspace
/// folders, or its root URI when it sends no usable folder. Empty when the
/// client says neither.
fn workspace_roots(params: &InitializeParams) -> Vec<PathBuf> {
    let folders = params
        .workspace_folders
        .iter()
        .flatten()
        .map(|folder| &folder.uri);
    let roots: Vec<PathBuf> = folders.filter_map(local_path).collect();
    if roots.is_empty() {
        root_uri(params).and_then(local_path).into_iter().collect()
    } else {
        roots
    }
}

#[allow(
    deprecated,
    reason = "clients that predate workspace folders send only rootUri"
)]
fn root_uri(params: &InitializeParams) -> Option<&Uri> {
    params.root_uri.as_ref()
}

/// The local path of a `file:` URI, rebuilt from its components so that it
/// uses the platform's separators: on Windows the URI decoding yields
/// `C:/Users/...`, and joining a file name onto that would mix `/` and `\`
/// in paths shown in the logs.
fn local_path(uri: &Uri) -> Option<PathBuf> {
    uri.to_file_path()
        .map(|path| path.components().collect::<PathBuf>())
}

impl LanguageServer for Backend {
    fn initialize(
        &self,
        params: InitializeParams,
    ) -> impl Future<Output = Result<InitializeResult>> + Send {
        let _ = self.workspace_roots.set(workspace_roots(&params).into());
        let refresh_supported = params
            .capabilities
            .workspace
            .and_then(|workspace| workspace.inlay_hint)
            .and_then(|inlay_hint| inlay_hint.refresh_support)
            == Some(true);
        self.sizes.set_refresh_supported(refresh_supported);

        let save_without_text = true.into();
        ready(Ok(InitializeResult {
            capabilities: ServerCapabilities {
                text_document_sync: Some(TextDocumentSyncCapability::Options(
                    TextDocumentSyncOptions {
                        open_close: Some(true),
                        change: Some(TextDocumentSyncKind::FULL),
                        save: Some(save_without_text),
                        ..Default::default()
                    },
                )),
                inlay_hint_provider: Some(OneOf::Left(true)),
                ..Default::default()
            },
            ..Default::default()
        }))
    }

    fn shutdown(&self) -> impl Future<Output = Result<()>> + Send {
        ready(Ok(()))
    }

    async fn did_open(&self, params: DidOpenTextDocumentParams) {
        let document = params.text_document;
        if !is_package_json(&document.uri) {
            return;
        }
        let refresh = self.documents.open(document.uri, document.text);
        self.update_queries(refresh).await;
    }

    fn did_change(&self, params: DidChangeTextDocumentParams) -> impl Future<Output = ()> + Send {
        if let Some(whole_document) = params.content_changes.into_iter().last() {
            self.documents
                .change(&params.text_document.uri, whole_document.text);
        }
        ready(())
    }

    async fn did_save(&self, params: DidSaveTextDocumentParams) {
        let uri = params.text_document.uri;
        if let Some(refresh) = self.documents.start_refresh(&uri) {
            self.update_queries(refresh).await;
            self.refresh_once_settled(uri);
        }
    }

    fn did_close(&self, params: DidCloseTextDocumentParams) -> impl Future<Output = ()> + Send {
        self.documents.close(&params.text_document.uri);
        ready(())
    }

    /// Answers with the hints of the requested range, after waiting for the
    /// sizes behind them: while the document's queries are being computed, or
    /// any dependency in the range has a size still being fetched, the answer
    /// is held, for at most the configured wait limit. It then contains
    /// whatever is known at that moment.
    ///
    /// Zed keeps hints in chunks of 50 lines, and on `workspace/inlayHint/refresh`
    /// it drops this server's hints from every chunk but asks again only for
    /// the chunks on screen. It then counts the server as asked for the whole
    /// file, so a chunk that was off screen stays without its sizes until the
    /// text changes. Refreshing whenever a size arrives would therefore erase
    /// the hints of the chunks the user has not scrolled to yet. Instead, the
    /// first answer for a chunk is made complete, and a refresh is sent only
    /// after a save, see [`Backend::refresh_once_settled`].
    ///
    /// Cancel safe: Zed may cancel the request, which drops this future and
    /// stops the wait.
    async fn inlay_hint(&self, params: InlayHintParams) -> Result<Option<Vec<InlayHint>>> {
        let uri = &params.text_document.uri;
        self.settling.wait(uri, &params.range).await;
        let hints = self
            .documents
            .hint_queries(uri, &params.range)
            .into_iter()
            .filter_map(|(position, query)| {
                let gzip = self.sizes.gzip(&query)?;
                Some(InlayHint {
                    position,
                    label: format_size(gzip).into(),
                    kind: None,
                    text_edits: None,
                    tooltip: None,
                    padding_left: Some(true),
                    padding_right: None,
                    data: None,
                })
            })
            .collect();
        Ok(Some(hints))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn local_path_uses_windows_separators() {
        let uri: Uri = "file:///C:/Users/someone/project/package.json"
            .parse()
            .unwrap();
        assert_eq!(
            local_path(&uri),
            Some(PathBuf::from(r"C:\Users\someone\project\package.json"))
        );
    }

    #[test]
    fn local_path_round_trips_a_native_path() {
        let path = std::env::temp_dir().join("project").join("package.json");
        let uri = Uri::from_file_path(&path).unwrap();
        assert_eq!(local_path(&uri), Some(path));
    }
}
