//! rustls client connector: the TLS dialling half of `spiral-net`.
//!
//! `spiral-network`'s HTTP client dials plain TCP for `http://` and
//! delegates `https://`/`wss://` upgrades to [`TlsConnector`] here,
//! so certificate verification policy (Mozilla roots via
//! `webpki-roots`, the `ring` crypto provider, TLS 1.2+ only)
//! lives in one place. There is no plaintext fallback: a failed
//! handshake is an error, never a downgrade.
//!
//! The connector advertises `http/1.1` in ALPN. HTTP/2 over ALPN
//! is not negotiated (see the M2-10 PR spike note); when it lands,
//! `h2` joins this list and the caller negotiates per-connection.

use std::net::IpAddr;
use std::sync::Arc;

use rustls::pki_types::{CertificateDer, ServerName};
use rustls::{ClientConfig, RootCertStore};
use spiral_core::{Error, Result};
use tokio::net::TcpStream;
use tokio_rustls::client::TlsStream;

/// Build a rustls client configuration trusting exactly `roots`
/// (DER-encoded trust anchors), with the `ring` provider and the
/// safe default protocol versions (TLS 1.2 and 1.3).
///
/// # Errors
///
/// Returns [`Error::Network`] when no supplied certificate parses
/// as a trust anchor, or when the provider cannot build a
/// configuration.
pub fn build_client_config(roots: impl IntoIterator<Item = Vec<u8>>) -> Result<Arc<ClientConfig>> {
    let mut store = RootCertStore::empty();
    let ders: Vec<CertificateDer<'static>> = roots.into_iter().map(CertificateDer::from).collect();
    let (added, _skipped) = store.add_parsable_certificates(ders);
    if added == 0 {
        return Err(Error::Network(
            "TLS: no usable root certificates supplied".to_string(),
        ));
    }
    client_config_from_store(store)
}

/// Build a client configuration over an existing root store.
fn client_config_from_store(store: RootCertStore) -> Result<Arc<ClientConfig>> {
    // `default_provider` is deprecated upstream only as a nudge
    // toward post-quantum key exchange; the `ring` suite list it
    // returns is exactly the provider this build pins, and the
    // explicit provider keeps that choice honest (no process-wide
    // default to disagree with tests).
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| Error::Network(format!("TLS: protocol versions unavailable: {e}")))?
        .with_root_certificates(store)
        .with_no_client_auth();
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(Arc::new(config))
}

/// The production client configuration: Mozilla roots from
/// `webpki-roots`, compiled in.
///
/// # Errors
///
/// Returns [`Error::Network`] if the compiled-in roots cannot be
/// installed (they are part of the binary, so this is a build
/// defect rather than a runtime condition).
pub fn webpki_client_config() -> Result<Arc<ClientConfig>> {
    let mut store = RootCertStore::empty();
    store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    if store.roots.is_empty() {
        return Err(Error::Network(
            "TLS: compiled-in webpki roots are empty".to_string(),
        ));
    }
    client_config_from_store(store)
}

/// Convert a resolver-facing host (unbracketed IPv6 allowed) into
/// a rustls `ServerName` for SNI and certificate verification.
///
/// IP literals become IP-address server names (verified against
/// the certificate's IP SANs); domain names must be valid DNS
/// names.
///
/// # Errors
///
/// Returns [`Error::Network`] for an empty host or a name rustls
/// rejects.
pub fn server_name_for_host(host: &str) -> Result<ServerName<'static>> {
    let host = host.trim().trim_start_matches('[').trim_end_matches(']');
    if host.is_empty() {
        return Err(Error::Network(
            "TLS: empty host for server name".to_string(),
        ));
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        return Ok(ServerName::from(ip));
    }
    ServerName::try_from(host.to_string())
        .map_err(|e| Error::Network(format!("TLS: invalid server name {host:?}: {e}")))
}

/// A reusable rustls client connector.
///
/// Wraps one [`ClientConfig`]; clone the `Arc` inside rather than
/// rebuilding roots per connection. Production connectors come
/// from [`TlsConnector::new`] (webpki roots); tests and embedded
/// deployments supply their own roots via
/// [`TlsConnector::with_root_certificates`] or a prebuilt config
/// via [`TlsConnector::with_client_config`].
#[derive(Clone)]
pub struct TlsConnector {
    connector: tokio_rustls::TlsConnector,
    config: Arc<ClientConfig>,
}

impl TlsConnector {
    /// The production connector: Mozilla roots via `webpki-roots`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Network`] if the compiled-in roots cannot
    /// be installed (a build defect; see [`webpki_client_config`]).
    pub fn new() -> Result<Self> {
        Ok(Self::with_client_config(webpki_client_config()?))
    }

    /// A connector trusting exactly `roots` (DER trust anchors).
    ///
    /// # Errors
    ///
    /// Returns [`Error::Network`] when no root parses, as
    /// [`build_client_config`].
    pub fn with_root_certificates(roots: impl IntoIterator<Item = Vec<u8>>) -> Result<Self> {
        Ok(Self::with_client_config(build_client_config(roots)?))
    }

    /// A connector over a prebuilt rustls client configuration.
    #[must_use]
    pub fn with_client_config(config: Arc<ClientConfig>) -> Self {
        Self {
            connector: tokio_rustls::TlsConnector::from(config.clone()),
            config,
        }
    }

    /// The underlying client configuration.
    #[must_use]
    pub fn client_config(&self) -> &Arc<ClientConfig> {
        &self.config
    }

    /// Upgrade `stream` to TLS for `host` (SNI + verification).
    ///
    /// # Errors
    ///
    /// Returns [`Error::Network`] on an invalid server name, a
    /// handshake failure, or certificate verification failure.
    /// Never falls back to plaintext.
    pub async fn connect(&self, stream: TcpStream, host: &str) -> Result<TlsStream<TcpStream>> {
        let server_name = server_name_for_host(host)?;
        self.connector
            .connect(server_name, stream)
            .await
            .map_err(|e| Error::Network(format!("TLS handshake with {host} failed: {e}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustls::pki_types::PrivateKeyDer;
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    /// A self-signed loopback credential plus the client/server
    /// configurations built from it.
    struct TestRig {
        client: TlsConnector,
        server: Arc<rustls::ServerConfig>,
    }

    #[allow(deprecated)] // ring provider pin; see client_config_from_store
    fn rig() -> TestRig {
        let generated =
            rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).expect("rcgen cert");
        let cert_der = generated.cert.der().to_vec();
        let key_der = generated.signing_key.serialize_der();
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let certs = vec![CertificateDer::from(cert_der.clone())];
        let key = PrivateKeyDer::try_from(key_der).expect("key der parses");
        let server = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .expect("server protocol versions")
            .with_no_client_auth()
            .with_single_cert(certs, key)
            .expect("server cert installs");
        let client =
            TlsConnector::with_root_certificates([cert_der.clone()]).expect("client connector");
        TestRig {
            client,
            server: Arc::new(server),
        }
    }

    async fn spawn_tls_echo(server: Arc<rustls::ServerConfig>) -> u16 {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.expect("bind");
        let port = listener.local_addr().expect("addr").port();
        tokio::spawn(async move {
            let Ok((stream, _)) = listener.accept().await else {
                return;
            };
            let acceptor = tokio_rustls::TlsAcceptor::from(server);
            let Ok(mut tls) = acceptor.accept(stream).await else {
                return;
            };
            let mut buf = [0u8; 4];
            if tls.read_exact(&mut buf).await.is_ok() {
                let _ = tls.write_all(b"pong").await;
                let _ = tls.flush().await;
            }
        });
        port
    }

    #[tokio::test]
    async fn tls_handshake_and_echo_over_loopback() {
        let rig = rig();
        let port = spawn_tls_echo(rig.server.clone()).await;
        let stream = TcpStream::connect(("127.0.0.1", port))
            .await
            .expect("tcp connect");
        let mut tls = tokio::time::timeout(
            Duration::from_secs(5),
            rig.client.connect(stream, "localhost"),
        )
        .await
        .expect("handshake within deadline")
        .expect("TLS handshake verifies against test root");
        tls.write_all(b"ping").await.expect("write");
        let mut buf = [0u8; 4];
        tls.read_exact(&mut buf).await.expect("read");
        assert_eq!(&buf, b"pong");
    }

    #[tokio::test]
    async fn tls_rejects_wrong_server_name() {
        let rig = rig();
        let port = spawn_tls_echo(rig.server.clone()).await;
        let stream = TcpStream::connect(("127.0.0.1", port))
            .await
            .expect("tcp connect");
        let result = tokio::time::timeout(
            Duration::from_secs(5),
            rig.client.connect(stream, "wrong.example"),
        )
        .await
        .expect("handshake attempt within deadline");
        assert!(result.is_err(), "mismatched name must fail verification");
    }

    #[test]
    fn build_client_config_rejects_empty_roots() {
        let result = build_client_config(Vec::<Vec<u8>>::new());
        assert!(result.is_err());
    }

    #[test]
    fn webpki_config_installs_roots() {
        let config = webpki_client_config().expect("webpki roots install");
        assert_eq!(config.alpn_protocols, vec![b"http/1.1".to_vec()]);
        let connector = TlsConnector::with_client_config(config);
        assert_eq!(
            connector.client_config().alpn_protocols,
            vec![b"http/1.1".to_vec()]
        );
    }

    #[test]
    fn server_name_parsing() {
        assert!(server_name_for_host("example.com").is_ok());
        assert!(server_name_for_host("127.0.0.1").is_ok());
        assert!(server_name_for_host("[::1]").is_ok());
        assert!(server_name_for_host("").is_err());
        assert!(server_name_for_host("bad_name!").is_err());
    }
}
