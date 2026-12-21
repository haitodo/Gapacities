pub mod ast;
pub mod backup;
pub mod blob_store;
pub mod capacities_import;
pub mod cf_analytics;
pub mod db;
pub mod diagnostics;
pub mod error;
pub mod graph;
pub mod image_sanitizer;
pub mod models;
pub mod pq_crypto;
pub mod runtime;
pub mod security;
pub mod sync_engine;
pub mod sync_primitives;
pub mod vault_crypto;
pub mod weblink;
pub mod win_fs;

/// Configures platform-safe TLS root certificates for `reqwest::ClientBuilder`.
///
/// On Android (`cfg(not(windows))`), `reqwest 0.13`'s default `rustls` feature delegates certificate
/// verification to `rustls-platform-verifier`, whose Android backend panics (`expect`) unless
/// explicitly initialized with a JVM `Context` and companion Kotlin AAR. Using Mozilla's audited
/// `webpki-root-certs` via `tls_certs_only` bypasses `rustls-platform-verifier` completely, keeps
/// TLS 100% pure Rust with zero JNI/AAR coupling, and ignores user-installed MITM proxy CAs.
pub(crate) fn configure_platform_tls(
    builder: reqwest::ClientBuilder,
) -> Result<reqwest::ClientBuilder, String> {
    #[cfg(not(windows))]
    {
        let certs: Vec<reqwest::Certificate> = webpki_root_certs::TLS_SERVER_ROOT_CERTS
            .iter()
            .map(|c| reqwest::Certificate::from_der(c.as_ref()))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| format!("Failed to parse WebPKI root certificates: {e}"))?;
        Ok(builder.tls_certs_only(certs))
    }
    #[cfg(windows)]
    {
        Ok(builder)
    }
}
