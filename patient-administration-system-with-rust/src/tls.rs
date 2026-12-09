//! The TLS crypto provider, chosen in this one place (NFR-39, spec/post-quantum-cryptography).
//!
//! aws-lc-rs, because it has the hybrid key exchange `X25519MLKEM768` and offers it first; ring has no
//! post-quantum group. reqwest is built with `rustls-no-provider`, so a process-wide provider must be
//! installed before the first client is built, or reqwest panics. Every place that builds an HTTP client calls
//! [`ensure_provider`], and so does `main`, so tests and binaries both get it.
//!
//! The database connection does not use what is installed here: sqlx builds its own from the provider its
//! `tls-rustls-aws-lc-rs` feature names, which is the same one (`scripts/check-pg-tls-groups.sh`).

use rustls::NamedGroup;
use rustls::crypto::CryptoProvider;

/// The provider this process uses for TLS: for a configuration that is built with an explicit provider.
#[must_use]
pub fn provider() -> CryptoProvider {
    rustls::crypto::aws_lc_rs::default_provider()
}

/// Whether `provider` offers the hybrid before any other group.
#[must_use]
pub fn prefers_hybrid(provider: &CryptoProvider) -> bool {
    provider
        .kx_groups
        .first()
        .is_some_and(|g| g.name() == NamedGroup::X25519MLKEM768)
}

/// Install [`provider`] as the process's rustls provider. Safe to call from anywhere, any number of times; if
/// another provider was installed first, that one stays, and if it does not prefer the hybrid that is logged,
/// because the connections would still succeed.
pub fn ensure_provider() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        // An error means a provider is installed already; the check below looks at whichever it is.
        let _ = provider().install_default();
        if !CryptoProvider::get_default().is_some_and(|p| prefers_hybrid(p)) {
            tracing::warn!(
                target: "pas::tls",
                "the installed TLS provider does not prefer X25519MLKEM768; outbound key exchange is classical"
            );
        }
    });
}

#[cfg(test)]
mod tests {
    use rustls::NamedGroup;

    #[test]
    fn the_installed_provider_offers_the_hybrid_first() {
        super::ensure_provider();
        super::ensure_provider();
        let installed = rustls::crypto::CryptoProvider::get_default().expect("installed");
        assert!(super::prefers_hybrid(installed));
        // A classical group stays on offer, so an older peer still connects.
        assert!(
            installed
                .kx_groups
                .iter()
                .any(|g| g.name() == NamedGroup::X25519)
        );
        assert!(reqwest::Client::builder().build().is_ok());
    }
}
