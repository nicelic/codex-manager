use std::sync::{Arc, OnceLock};

static RUSTLS_PROVIDER_INIT: OnceLock<()> = OnceLock::new();

/// Ensures the process-wide `rustls` crypto provider is initialized to `aws-lc-rs`
/// before any TLS client or server (`rustls`, `reqwest`, `quinn`, `tokio-tungstenite`) is built.
pub fn ensure_rustls_provider() -> Arc<rustls::crypto::CryptoProvider> {
    RUSTLS_PROVIDER_INIT.get_or_init(|| {
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    });
    rustls::crypto::CryptoProvider::get_default()
        .cloned()
        .unwrap_or_else(|| Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
}
