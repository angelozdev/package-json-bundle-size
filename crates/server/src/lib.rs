//! Language server that shows bundlephobia sizes as inlay hints in package.json.

mod backend;
mod bundlephobia;
mod changes;
mod disk_cache;
mod documents;
pub mod limiter;
mod lock;
mod settling;
mod sizes;

use std::path::PathBuf;
use std::time::Duration;

use tower_lsp_server::{LspService, Server};

use crate::backend::Backend;

const DEFAULT_API_URL: &str = "https://bundlephobia.com";
const CACHE_DIR_NAME: &str = "package-json-bundle-size-lsp";
const DEFAULT_HINT_WAIT: Duration = Duration::from_secs(10);

/// How many requests and notifications the server handles at once. An inlay
/// hint request can be held for the whole of [`Config::hint_wait`], and the
/// library's default of 4 handlers would let four held requests keep every
/// message queued behind them, `didChange`, `didSave` and `didClose`
/// included, from being handled. Zed sends one request per visible chunk of
/// 50 lines and cancels the ones it no longer needs, so a handful of held
/// requests per open document is the most that happens; 64 leaves room for
/// many documents without letting the number of handlers grow without bound.
/// Messages still start in the order they arrive, which is what keeps a
/// `didChange` ahead of the request that follows it.
const MAX_CONCURRENT_HANDLERS: usize = 64;

/// Settings given to the server on the command line.
pub struct Config {
    /// Base URL of the bundlephobia API.
    pub api_url: String,
    /// Directory where fetched sizes are kept between sessions, or `None` to
    /// keep them in memory only.
    pub cache_dir: Option<PathBuf>,
    /// How long an inlay hint request is held while the sizes it asks for are
    /// still being fetched, and how long the refresh after a save waits for
    /// the saved document's sizes. When it passes, the request is answered
    /// with the sizes known by then.
    pub hint_wait: Duration,
}

impl Config {
    /// Reads `--api-url <url>`, `--cache-dir <dir>` and `--hint-wait-ms <ms>`;
    /// any other argument is ignored, and so is a `--hint-wait-ms` value that
    /// is not a whole number of milliseconds. Without `--api-url`, the API is
    /// `https://bundlephobia.com`. Without `--cache-dir`, sizes are cached in a
    /// `package-json-bundle-size-lsp` folder of the system cache directory, or
    /// not at all when the system has none. Without `--hint-wait-ms`, the wait
    /// is 10 seconds.
    #[must_use]
    pub fn from_args(mut args: impl Iterator<Item = String>) -> Config {
        let mut api_url = DEFAULT_API_URL.to_owned();
        let mut cache_dir = None;
        let mut hint_wait = DEFAULT_HINT_WAIT;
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
                "--hint-wait-ms" => {
                    if let Some(millis) = args.next().and_then(|millis| millis.parse().ok()) {
                        hint_wait = Duration::from_millis(millis);
                    }
                }
                _ => {}
            }
        }
        let cache_dir = cache_dir.or_else(|| dirs::cache_dir().map(|dir| dir.join(CACHE_DIR_NAME)));
        Config {
            api_url,
            cache_dir,
            hint_wait,
        }
    }
}

/// Serves LSP over stdio until the client exits.
pub async fn run(config: Config) {
    let (service, socket) = LspService::new(|client| Backend::new(client, &config));
    Server::new(tokio::io::stdin(), tokio::io::stdout(), socket)
        .concurrency_level(MAX_CONCURRENT_HANDLERS)
        .serve(service)
        .await;
}
