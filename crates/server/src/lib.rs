//! Language server that shows bundlephobia sizes as inlay hints in package.json.

mod backend;
mod bundlephobia;
mod disk_cache;
mod documents;
pub mod limiter;
mod lock;
mod sizes;

use std::path::PathBuf;

use tower_lsp_server::{LspService, Server};

use crate::backend::Backend;

const DEFAULT_API_URL: &str = "https://bundlephobia.com";
const CACHE_DIR_NAME: &str = "package-json-bundle-size-lsp";

/// Settings given to the server on the command line.
pub struct Config {
    /// Base URL of the bundlephobia API.
    pub api_url: String,
    /// Directory where fetched sizes are kept between sessions, or `None` to
    /// keep them in memory only.
    pub cache_dir: Option<PathBuf>,
}

impl Config {
    /// Reads `--api-url <url>` and `--cache-dir <dir>`; any other argument is
    /// ignored. Without `--api-url`, the API is `https://bundlephobia.com`.
    /// Without `--cache-dir`, sizes are cached in a `package-json-bundle-size-lsp`
    /// folder of the system cache directory, or not at all when the system has
    /// none.
    #[must_use]
    pub fn from_args(mut args: impl Iterator<Item = String>) -> Config {
        let mut api_url = DEFAULT_API_URL.to_owned();
        let mut cache_dir = None;
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--api-url" => {
                    if let Some(url) = args.next() {
                        api_url = url;
                    }
                }
                "--cache-dir" => {
                    if let Some(dir) = args.next() {
                        cache_dir = Some(PathBuf::from(dir));
                    }
                }
                _ => {}
            }
        }
        let cache_dir = cache_dir.or_else(|| dirs::cache_dir().map(|dir| dir.join(CACHE_DIR_NAME)));
        Config { api_url, cache_dir }
    }
}

/// Serves LSP over stdio until the client exits.
pub async fn run(config: Config) {
    let (service, socket) = LspService::new(|client| Backend::new(client, &config));
    Server::new(tokio::io::stdin(), tokio::io::stdout(), socket)
        .serve(service)
        .await;
}
