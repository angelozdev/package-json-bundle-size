use package_json_bundle_size_lsp::{Config, run};

#[tokio::main]
async fn main() {
    install_tls_crypto_provider();
    run(Config::from_args(std::env::args().skip(1))).await;
}

/// reqwest is built without a bundled TLS crypto provider, so one must be
/// installed before the first client is created. An error only means that one
/// is already installed.
fn install_tls_crypto_provider() {
    let _ = rustls::crypto::ring::default_provider().install_default();
}
