//! rustls client connector: the TLS dialling half of `spiral-net`.
//!
//! `spiral-network`'s HTTP client dials plain TCP for `http://` and
//! delegates `https://`/`wss://` upgrades to [`TlsConnector`] here,
//! so certificate verification policy (Mozilla roots via
//! `webpki-roots`, the `ring` crypto provider, TLS 1.2+ only)
//! lives in one place. There is no plaintext fallback: a failed
//! handshake is an error, never a downgrade.
//!
//! The connector advertises `h2` then `http/1.1` in ALPN
//! (M3-07): HTTP/2 is negotiated when the server selects it and
//! the caller drives the connection with the matching HTTP
//! version (see [`negotiated_alpn`]). WebSocket dials use
//! [`TlsConnector::http11_only`], because the RFC 6455 upgrade
//! is an HTTP/1.1 exchange a server selecting `h2` would not
//! answer.

use std::net::IpAddr;
use std::sync::Arc;

use rustls::pki_types::{CertificateDer, ServerName};
use rustls::{ClientConfig, RootCertStore};
use spiral_core::{Error, LoadFailure, Result};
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
    // M3-07: prefer HTTP/2, fall back to HTTP/1.1 by server
    // selection (ALPN rules: the server picks; the caller reads
    // the negotiated protocol off the finished stream).
    config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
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

    /// A variant of this connector advertising only `http/1.1`
    /// in ALPN (M3-07). Used for WebSocket dials, whose RFC 6455
    /// upgrade handshake must not be negotiated as HTTP/2.
    /// Trust roots and protocol versions are the same as this
    /// connector's; only the ALPN list differs.
    #[must_use]
    pub fn http11_only(&self) -> Self {
        let mut config = (*self.config).clone();
        config.alpn_protocols = vec![b"http/1.1".to_vec()];
        Self::with_client_config(Arc::new(config))
    }

    /// Upgrade `stream` to TLS for `host` (SNI + verification).
    ///
    /// # Errors
    ///
    /// Returns [`Error::Network`] on an invalid server name, and
    /// [`Error::Load`] on a handshake or certificate failure.
    /// Never falls back to plaintext.
    pub async fn connect(&self, stream: TcpStream, host: &str) -> Result<TlsStream<TcpStream>> {
        let server_name = server_name_for_host(host)?;
        self.connector
            .connect(server_name, stream)
            .await
            .map_err(|e| Error::Load {
                cause: handshake_failure(&e),
                host: host.to_string(),
                detail: format!("TLS handshake with {host} failed: {e}"),
            })
    }
}

/// Why a handshake failed, from the rustls error inside `error`.
fn handshake_failure(error: &std::io::Error) -> LoadFailure {
    use rustls::CertificateError as C;
    let certificate = match error
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<rustls::Error>())
    {
        Some(rustls::Error::InvalidCertificate(certificate)) => certificate,
        _ => return LoadFailure::SecureConnection,
    };
    match certificate {
        C::Expired => LoadFailure::CertificateExpired { days: None },
        C::ExpiredContext { time, not_after } => LoadFailure::CertificateExpired {
            days: Some(time.as_secs().saturating_sub(not_after.as_secs()) / 86_400),
        },
        C::NotValidYet | C::NotValidYetContext { .. } => LoadFailure::CertificateNotYetValid,
        C::NotValidForName | C::NotValidForNameContext { .. } => LoadFailure::CertificateWrongHost,
        C::UnknownIssuer => LoadFailure::CertificateUntrusted,
        _ => LoadFailure::CertificateInvalid,
    }
}

/// The ALPN protocol negotiated on a finished client TLS
/// stream (`Some(b"h2")`, `Some(b"http/1.1")`, or `None` when
/// the server selected none). The HTTP client keys its
/// per-connection HTTP version off this (M3-07).
#[must_use]
pub fn negotiated_alpn(stream: &TlsStream<TcpStream>) -> Option<&[u8]> {
    stream.get_ref().1.alpn_protocol()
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

    fn rig() -> TestRig {
        rig_valid(2001, 3001)
    }

    /// A rig whose certificate is valid between two new years.
    #[allow(deprecated)] // ring provider pin; see client_config_from_store
    fn rig_valid(from: i32, until: i32) -> TestRig {
        let mut params =
            rcgen::CertificateParams::new(vec!["localhost".to_string()]).expect("params");
        params.not_before = rcgen::date_time_ymd(from, 1, 1);
        params.not_after = rcgen::date_time_ymd(until, 1, 1);
        let signing_key = rcgen::KeyPair::generate().expect("key");
        let cert_der = params
            .self_signed(&signing_key)
            .expect("rcgen cert")
            .der()
            .to_vec();
        let key_der = signing_key.serialize_der();
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let certs = vec![CertificateDer::from(cert_der.clone())];
        let key = PrivateKeyDer::try_from(key_der).expect("key der parses");
        let mut server = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .expect("server protocol versions")
            .with_no_client_auth()
            .with_single_cert(certs, key)
            .expect("server cert installs");
        server.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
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

    /// The reason `client` gives for refusing `server` as `name`.
    async fn refusal(
        client: &TlsConnector,
        server: Arc<rustls::ServerConfig>,
        name: &str,
    ) -> LoadFailure {
        let port = spawn_tls_echo(server).await;
        let stream = TcpStream::connect(("127.0.0.1", port))
            .await
            .expect("tcp connect");
        match client.connect(stream, name).await {
            Err(Error::Load { cause, host, .. }) if host == name => cause,
            other => panic!("expected a load failure, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn certificate_failures_say_what_is_wrong() {
        let good = rig();
        assert_eq!(
            refusal(&good.client, good.server.clone(), "wrong.example").await,
            LoadFailure::CertificateWrongHost
        );
        assert_eq!(
            refusal(
                &TlsConnector::new().expect("connector"),
                good.server,
                "localhost"
            )
            .await,
            LoadFailure::CertificateUntrusted
        );
        let expired = rig_valid(2001, 2002);
        let cause = refusal(&expired.client, expired.server, "localhost").await;
        assert!(
            matches!(cause, LoadFailure::CertificateExpired { days: Some(days) } if days > 8000),
            "{cause:?}"
        );
        let early = rig_valid(3000, 3001);
        assert_eq!(
            refusal(&early.client, early.server, "localhost").await,
            LoadFailure::CertificateNotYetValid
        );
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
        assert_eq!(
            config.alpn_protocols,
            vec![b"h2".to_vec(), b"http/1.1".to_vec()]
        );
        let connector = TlsConnector::with_client_config(config);
        assert_eq!(
            connector.client_config().alpn_protocols,
            vec![b"h2".to_vec(), b"http/1.1".to_vec()]
        );
        // The HTTP/1.1-only variant keeps the roots, drops `h2`.
        let http11 = connector.http11_only();
        assert_eq!(
            http11.client_config().alpn_protocols,
            vec![b"http/1.1".to_vec()]
        );
    }

    #[tokio::test]
    async fn negotiated_alpn_reflects_server_selection() {
        let rig = rig();
        // Default connector offers `h2` first; the test server
        // selects it.
        let port = spawn_tls_echo(rig.server.clone()).await;
        let stream = TcpStream::connect(("127.0.0.1", port))
            .await
            .expect("tcp connect");
        let tls = tokio::time::timeout(
            Duration::from_secs(5),
            rig.client.connect(stream, "localhost"),
        )
        .await
        .expect("handshake within deadline")
        .expect("TLS handshake verifies");
        assert_eq!(negotiated_alpn(&tls), Some(b"h2".as_slice()));

        // The HTTP/1.1-only variant negotiates `http/1.1`.
        let port = spawn_tls_echo(rig.server.clone()).await;
        let stream = TcpStream::connect(("127.0.0.1", port))
            .await
            .expect("tcp connect");
        let tls = tokio::time::timeout(
            Duration::from_secs(5),
            rig.client.http11_only().connect(stream, "localhost"),
        )
        .await
        .expect("handshake within deadline")
        .expect("TLS handshake verifies");
        assert_eq!(negotiated_alpn(&tls), Some(b"http/1.1".as_slice()));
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
