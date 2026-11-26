use std::borrow::Cow;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use bundle_size_core::{LockedVersions, format_size};
use tower_lsp_server::jsonrpc::Result;
use tower_lsp_server::ls_types::{
    DidChangeTextDocumentParams, DidCloseTextDocumentParams, DidOpenTextDocumentParams,
    DidSaveTextDocumentParams, InitializeParams, InitializeResult, InlayHint, InlayHintParams,
    MessageType, OneOf, Position, ServerCapabilities, TextDocumentSyncCapability,
    TextDocumentSyncKind, TextDocumentSyncOptions, Uri,
};
use tower_lsp_server::{Client, LanguageServer};

use crate::Config;
use crate::bundlephobia::Bundlephobia;
use crate::disk_cache::DiskCache;
use crate::documents::{Documents, Refresh, is_package_json};
use crate::sizes::Sizes;

/// The language server: tracks the open `package.json` documents and serves
/// their size hints.
pub(crate) struct Backend {
    client: Client,
    documents: Documents,
    sizes: Arc<Sizes>,
    workspace_roots: OnceLock<Arc<[PathBuf]>>,
}

impl Backend {
    pub(crate) fn new(client: Client, config: &Config) -> Backend {
        Backend {
            documents: Documents::default(),
            sizes: Arc::new(Sizes::new(
                client.clone(),
                Bundlephobia::new(&config.api_url),
                config.cache_dir.as_deref().map(DiskCache::new),
            )),
            client,
            workspace_roots: OnceLock::new(),
        }
    }

    /// Recomputes the queries of a document once its lockfile has been read,
    /// then starts the fetches they need.
    async fn update_queries(&self, refresh: Refresh) {
        let locked = self.locked_versions(refresh.uri()).await;
        let queries = self.documents.finish_refresh(&refresh, locked.as_ref());
        self.sizes.request(queries);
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

fn local_path(uri: &Uri) -> Option<PathBuf> {
    uri.to_file_path().map(Cow::into_owned)
}

impl LanguageServer for Backend {
    async fn initialize(&self, params: InitializeParams) -> Result<InitializeResult> {
        let _ = self.workspace_roots.set(workspace_roots(&params).into());
        let refresh_supported = params
            .capabilities
            .workspace
            .and_then(|workspace| workspace.inlay_hint)
            .and_then(|inlay_hint| inlay_hint.refresh_support)
            == Some(true);
        self.sizes.set_refresh_supported(refresh_supported);

        let save_without_text = true.into();
        Ok(InitializeResult {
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
        })
    }

    async fn shutdown(&self) -> Result<()> {
        Ok(())
    }

    async fn did_open(&self, params: DidOpenTextDocumentParams) {
        let document = params.text_document;
        if !is_package_json(&document.uri) {
            return;
        }
        let refresh = self.documents.open(document.uri, document.text);
        self.update_queries(refresh).await;
    }

    async fn did_change(&self, params: DidChangeTextDocumentParams) {
        if let Some(whole_document) = params.content_changes.into_iter().last() {
            self.documents
                .change(&params.text_document.uri, whole_document.text);
        }
    }

    async fn did_save(&self, params: DidSaveTextDocumentParams) {
        if let Some(refresh) = self.documents.start_refresh(&params.text_document.uri) {
            self.update_queries(refresh).await;
        }
    }

    async fn did_close(&self, params: DidCloseTextDocumentParams) {
        self.documents.close(&params.text_document.uri);
    }

    async fn inlay_hint(&self, params: InlayHintParams) -> Result<Option<Vec<InlayHint>>> {
        let range = params.range;
        let hints = self
            .documents
            .entries(&params.text_document.uri)
            .into_iter()
            .filter_map(|(entry, query)| {
                let gzip = self.sizes.gzip(&query)?;
                let position =
                    Position::new(entry.hint_position.line, entry.hint_position.character);
                (range.start <= position && position <= range.end).then(|| InlayHint {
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
