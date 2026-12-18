//! Spiral Browser — DNS resolution, TLS connection, egress policy.
//!
//! # ADR 0010 (2026-12-18, M2-01) — contracts in `spiral-core`
//!
//! The [`Resolver`] trait contract (ADR 0004's native-`async fn`
//! shape) lives in `spiral_core`, next to the `FilterHook`
//! contract (ADR 0005): it is the shared boundary between this
//! crate's implementers and `spiral-network`'s `Client<R:
//! Resolver>`. This crate re-exports it as `spiral_net::Resolver`
//! so existing import paths keep working.
//!
//! # M2-10 — real DNS, TLS, egress confinement
//!
//! - [`DnsResolver`] now drives hickory-resolver (0.26 train)
//!   behind the same trait; the Phase 1 loopback stub is gone.
//!   IP-literal hosts short-circuit to themselves (hickory does
//!   the same internally; the explicit shortcut keeps loopback
//!   hermetic tests free of any resolver configuration).
//! - [`TlsConnector`] is the rustls client connector the HTTP
//!   client dials `https://`/`wss://` through, verifying against
//!   the Mozilla roots from `webpki-roots`.
//! - [`EgressPolicy`] is the egress-confinement policy lifted
//!   from Miton under ADR-0009 (see its module docs).

use std::net::IpAddr;

use spiral_core::{Error, Result};

pub mod egress_policy;
pub mod tls;

pub use egress_policy::{AddressClass, EgressDeny, EgressPolicy};
pub use tls::TlsConnector;

/// The DNS resolution contract, re-exported from
/// `spiral_core` (ADR 0010) so the `spiral_net::Resolver`
/// import path keeps working for existing consumers.
pub use spiral_core::Resolver;

/// DNS resolver backed by hickory-resolver (0.26 train).
///
/// Construct with [`DnsResolver::new`], then [`DnsResolver::init`]
/// to load the system resolver configuration (`/etc/resolv.conf`
/// on Unix). Resolution before init is an error rather than a
/// silent stub answer — the Phase 1 loopback-for-everything stub
/// this replaces hid exactly that class of wiring mistake.
pub struct DnsResolver {
    inner: Option<hickory_resolver::TokioResolver>,
}

impl DnsResolver {
    /// Create an uninitialised DNS resolver.
    pub fn new() -> Self {
        Self { inner: None }
    }

    /// Initialise from the system resolver configuration.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Network`] when the system configuration
    /// cannot be read or no name server can be built from it.
    pub fn init(&mut self) -> Result<()> {
        let resolver = hickory_resolver::TokioResolver::builder_tokio()
            .map_err(|e| Error::Network(format!("DNS system configuration unavailable: {e}")))?
            .build()
            .map_err(|e| Error::Network(format!("DNS resolver build failed: {e}")))?;
        self.inner = Some(resolver);
        log::info!("DNS resolver initialised (hickory)");
        Ok(())
    }

    /// Check whether the resolver has been initialised.
    pub fn is_initialized(&self) -> bool {
        self.inner.is_some()
    }

    /// Resolve a domain name (inherent method).
    ///
    /// This is a thin wrapper around the [`Resolver`]
    /// trait impl. The trait impl is the canonical
    /// API; this method exists for backward
    /// compatibility with call sites that used the inherent
    /// method directly.
    pub async fn resolve(&self, domain: &str) -> Result<Vec<IpAddr>> {
        Resolver::resolve(self, domain).await
    }
}

impl Resolver for DnsResolver {
    fn resolve(
        &self,
        domain: &str,
    ) -> impl std::future::Future<Output = Result<Vec<IpAddr>>> + Send {
        let inner = self.inner.clone();
        let domain = domain.to_string();
        async move {
            let resolver =
                inner.ok_or_else(|| Error::Network("Resolver not initialized".to_string()))?;
            // IP literals resolve to themselves without touching
            // the network (hickory does this too; spelling it out
            // keeps the behaviour independent of resolver config
            // such as search domains and `ndots`).
            let host = domain.trim().trim_start_matches('[').trim_end_matches(']');
            if let Ok(ip) = host.parse::<IpAddr>() {
                return Ok(vec![ip]);
            }
            if host.is_empty() {
                return Err(Error::Network("empty domain name".to_string()));
            }
            log::trace!("Resolving {host}");
            let lookup = resolver
                .lookup_ip(host)
                .await
                .map_err(|e| Error::Network(format!("resolving {host} failed: {e}")))?;
            let addresses: Vec<IpAddr> = lookup.iter().collect();
            if addresses.is_empty() {
                return Err(Error::Network(format!("no addresses resolved for {host}")));
            }
            Ok(addresses)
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

    #[test]
    fn test_init_resolver() {
        let mut resolver = DnsResolver::new();
        resolver.init().unwrap();
        assert!(resolver.is_initialized());
    }

    #[tokio::test]
    async fn test_resolve_before_init() {
        let resolver = DnsResolver::new();
        assert!(resolver.resolve("example.com").await.is_err());
        // Even an IP literal requires init: the gate is uniform.
        assert!(resolver.resolve("127.0.0.1").await.is_err());
    }

    #[tokio::test]
    async fn test_resolve_ip_literal_after_init() {
        // Hermetic: IP literals never touch the network.
        let mut resolver = DnsResolver::new();
        resolver.init().unwrap();
        let result = resolver.resolve("127.0.0.1").await.unwrap();
        assert_eq!(result, vec![IpAddr::from([127, 0, 0, 1])]);
        let v6 = resolver.resolve("[::1]").await.unwrap();
        assert_eq!(v6, vec!["::1".parse::<IpAddr>().unwrap()]);
    }

    #[tokio::test]
    async fn test_resolve_empty_domain_errors() {
        let mut resolver = DnsResolver::new();
        resolver.init().unwrap();
        assert!(resolver.resolve("").await.is_err());
        assert!(resolver.resolve("   ").await.is_err());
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
        let ips: Vec<IpAddr> = call(&resolver, "127.0.0.1").await.unwrap();
        assert_eq!(ips, vec![IpAddr::from([127, 0, 0, 1])]);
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
