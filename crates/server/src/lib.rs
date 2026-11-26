//! Language server that shows bundlephobia sizes as inlay hints in package.json.

mod backend;
mod bundlephobia;
mod documents;
mod lock;
mod sizes;

use tower_lsp_server::{LspService, Server};

use crate::backend::Backend;

const DEFAULT_API_URL: &str = "https://bundlephobia.com";

/// Settings given to the server on the command line.
pub struct Config {
    /// Base URL of the bundlephobia API.
    pub api_url: String,
}

impl Config {
    /// Reads `--api-url <url>`; any other argument is ignored. Without it, the
    /// API is `https://bundlephobia.com`.
    #[must_use]
    pub fn from_args(mut args: impl Iterator<Item = String>) -> Config {
        let mut api_url = DEFAULT_API_URL.to_owned();
        while let Some(arg) = args.next() {
            if arg == "--api-url"
                && let Some(url) = args.next()
            {
                api_url = url;
            }
        }
        Config { api_url }
    }
}

/// Serves LSP over stdio until the client exits.
pub async fn run(config: Config) {
    let (service, socket) = LspService::new(|client| Backend::new(client, &config));
    Server::new(tokio::io::stdin(), tokio::io::stdout(), socket)
        .serve(service)
        .await;
}
