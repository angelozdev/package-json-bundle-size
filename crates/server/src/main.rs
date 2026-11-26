//! The `package-json-bundle-size-lsp` binary: a language server over stdio.

use package_json_bundle_size_lsp::{Config, run};

#[tokio::main]
async fn main() {
    install_tls_crypto_provider();
    let args = std::env::args_os()
        .skip(1)
        .map(|arg| arg.to_string_lossy().into_owned());
    run(Config::from_args(args)).await;
}

/// reqwest is built without a bundled TLS crypto provider, so one must be
/// installed before the first client is created. An error only means that one
/// is already installed.
fn install_tls_crypto_provider() {
    let _ = rustls::crypto::ring::default_provider().install_default();
}
