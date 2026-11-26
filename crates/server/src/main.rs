use package_json_bundle_size_lsp::{Config, run};

#[tokio::main]
async fn main() {
    // reqwest is built without a bundled TLS crypto provider, so one must be
    // installed before the first client is created. An error only means that
    // one is already installed.
    let _ = rustls::crypto::ring::default_provider().install_default();
    run(Config::from_args(std::env::args().skip(1))).await;
}
