use std::sync::Arc;

use bundle_size_core::format_size;
use tower_lsp_server::jsonrpc::Result;
use tower_lsp_server::ls_types::{
    DidChangeTextDocumentParams, DidCloseTextDocumentParams, DidOpenTextDocumentParams,
    DidSaveTextDocumentParams, InitializeParams, InitializeResult, InlayHint, InlayHintParams,
    OneOf, Position, ServerCapabilities, TextDocumentSyncCapability, TextDocumentSyncKind,
    TextDocumentSyncOptions,
};
use tower_lsp_server::{Client, LanguageServer};

use crate::Config;
use crate::bundlephobia::Bundlephobia;
use crate::documents::{Documents, is_package_json};
use crate::sizes::Sizes;

pub(crate) struct Backend {
    documents: Documents,
    sizes: Arc<Sizes>,
}

impl Backend {
    pub(crate) fn new(client: Client, config: &Config) -> Backend {
        Backend {
            documents: Documents::default(),
            sizes: Arc::new(Sizes::new(client, Bundlephobia::new(&config.api_url))),
        }
    }
}

impl LanguageServer for Backend {
    async fn initialize(&self, params: InitializeParams) -> Result<InitializeResult> {
        let refresh_supported = params
            .capabilities
            .workspace
            .and_then(|workspace| workspace.inlay_hint)
            .and_then(|inlay_hint| inlay_hint.refresh_support)
            == Some(true);
        self.sizes.set_refresh_supported(refresh_supported);

        Ok(InitializeResult {
            capabilities: ServerCapabilities {
                text_document_sync: Some(TextDocumentSyncCapability::Options(
                    TextDocumentSyncOptions {
                        open_close: Some(true),
                        change: Some(TextDocumentSyncKind::FULL),
                        // Without the text: the server keeps what `didChange` sent.
                        save: Some(true.into()),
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
        let queries = self.documents.open(document.uri, document.text);
        self.sizes.request(queries);
    }

    async fn did_change(&self, params: DidChangeTextDocumentParams) {
        // Full sync: the last change carries the whole text.
        if let Some(change) = params.content_changes.into_iter().last() {
            self.documents
                .change(&params.text_document.uri, change.text);
        }
    }

    async fn did_save(&self, params: DidSaveTextDocumentParams) {
        // Queries the session already knows about are not fetched again.
        let queries = self.documents.save(&params.text_document.uri);
        self.sizes.request(queries);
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
