//! The `package-json-bundle-size-lsp` binary: a language server over stdio.

use std::process::ExitCode;

use package_json_bundle_size_lsp::{Config, run};
use tokio::runtime::Builder;

/// Runs the server on a runtime of its own instead of `#[tokio::main]`:
/// dropping a runtime waits for every blocking task, and one stuck in a DNS
/// lookup or a disk cache read would keep the process alive after the client
/// has said `exit`. [`tokio::runtime::Runtime::shutdown_background`] leaves such
/// tasks behind and lets the process end.
fn main() -> ExitCode {
    install_tls_crypto_provider();
    let runtime = match Builder::new_multi_thread().enable_all().build() {
        Ok(runtime) => runtime,
        Err(err) => {
            eprintln!("package-json-bundle-size-lsp: cannot start the async runtime: {err}");
            return ExitCode::FAILURE;
        }
    };
    let args = std::env::args_os()
        .skip(1)
        .map(|arg| arg.to_string_lossy().into_owned());
    runtime.block_on(run(Config::from_args(args)));
    runtime.shutdown_background();
    ExitCode::SUCCESS
}

/// reqwest is built without a bundled TLS crypto provider, so one must be
/// installed before the first client is created. An error only means that one
/// is already installed.
fn install_tls_crypto_provider() {
    let _ = rustls::crypto::ring::default_provider().install_default();
}
