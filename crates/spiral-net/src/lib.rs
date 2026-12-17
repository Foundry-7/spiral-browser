//! Spiral Browser — DNS resolution
//!
//! The `DnsResolver` implementer for Spiral Browser.
//!
//! # ADR 0010 (2026-12-18, M2-01) — contracts in `spiral-core`
//!
//! The [`Resolver`] trait contract (ADR 0004's native-`async fn`
//! shape) now lives in `spiral_core`, next to the `FilterHook`
//! contract (ADR 0005): it is the shared boundary between this
//! crate's implementers and `spiral-network`'s `Client<R:
//! Resolver>`. This crate re-exports it as `spiral_net::Resolver`
//! so existing import paths keep working. The dead `TlsConfig`
//! type was retired with the move — no TLS code exists yet
//! (`https://` is rejected explicitly in `spiral-network`), and
//! the M2-10 rustls work will define its real configuration
//! shape alongside its code.
//!
//! [`DnsResolver`] is the Phase 1 stub implementer: it returns
//! loopback for every domain once initialised. Real DNS
//! (hickory) arrives behind the same trait in M2-10.

use std::net::IpAddr;

use spiral_core::{Error, Result};

/// The DNS resolution contract, re-exported from
/// `spiral_core` (ADR 0010) so the `spiral_net::Resolver`
/// import path keeps working for existing consumers.
pub use spiral_core::Resolver;

/// DNS resolver (Phase 1 stub).
///
/// The Phase 1 stub returns a single loopback address
/// (`127.0.0.1`) for every domain. Real DNS (hickory)
/// arrives behind the same trait in M2-10.
pub struct DnsResolver {
    /// Resolver is initialized.
    initialized: bool,
}

impl DnsResolver {
    /// Create a new DNS resolver.
    pub fn new() -> Self {
        Self { initialized: false }
    }

    /// Initialize the resolver.
    pub fn init(&mut self) -> Result<()> {
        // Phase 1: Basic setup
        // Phase 2: hickory-dns integration
        self.initialized = true;
        log::info!("DNS resolver initialized");
        Ok(())
    }

    /// Check if resolver is initialized.
    pub fn is_initialized(&self) -> bool {
        self.initialized
    }

    /// Resolve a domain name (inherent method).
    ///
    /// This is a thin wrapper around the [`Resolver`]
    /// trait impl. The trait impl is the canonical
    /// API; this method exists for backward
    /// compatibility with M4.4 call sites that used
    /// the inherent method directly.
    pub async fn resolve(&self, domain: &str) -> Result<Vec<IpAddr>> {
        Resolver::resolve(self, domain).await
    }
}

impl Resolver for DnsResolver {
    fn resolve(
        &self,
        domain: &str,
    ) -> impl std::future::Future<Output = Result<Vec<IpAddr>>> + Send {
        // Phase 1 stub: require init, then return a
        // loopback address. Real DNS (hickory, M2-10)
        // will replace this behind the same trait.
        let initialized = self.initialized;
        let domain = domain.to_string();
        async move {
            if !initialized {
                return Err(Error::Network("Resolver not initialized".to_string()));
            }
            log::trace!("Resolving {}", domain);
            Ok(vec![IpAddr::from([127, 0, 0, 1])])
        }
    }
}

impl Default for DnsResolver {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_create_resolver() {
        let resolver = DnsResolver::new();
        assert!(!resolver.is_initialized());
    }

    #[tokio::test]
    async fn test_init_resolver() {
        let mut resolver = DnsResolver::new();
        resolver.init().unwrap();
        assert!(resolver.is_initialized());
    }

    #[tokio::test]
    async fn test_resolve_before_init() {
        let resolver = DnsResolver::new();
        assert!(resolver.resolve("example.com").await.is_err());
    }

    #[tokio::test]
    async fn test_resolve_after_init() {
        let mut resolver = DnsResolver::new();
        resolver.init().unwrap();
        let result = resolver.resolve("example.com").await.unwrap();
        assert!(!result.is_empty());
    }

    #[tokio::test]
    async fn test_resolve_via_trait_bound() {
        // The `Resolver` trait uses native `async fn`
        // in traits, which is not dyn-compatible.
        // Consumers take the resolver by generic bound
        // (e.g. `R: Resolver`). This test mirrors that
        // pattern at the lib level.
        async fn call<R: Resolver>(r: &R, domain: &str) -> Result<Vec<IpAddr>> {
            r.resolve(domain).await
        }

        let mut resolver = DnsResolver::new();
        resolver.init().unwrap();
        let ips: Vec<IpAddr> = call(&resolver, "example.com").await.unwrap();
        assert!(!ips.is_empty());
        assert!(ips.iter().all(IpAddr::is_loopback));
    }

    #[test]
    fn test_resolver_trait_is_documented() {
        // Compile-time check: the trait is reachable
        // by name from inside the lib. The audit's
        // "outside the lib" check is exercised by the
        // tests/resolver_surface.rs file.
        fn _check<R: Resolver>() {}
        _check::<DnsResolver>();
    }
}
