//! M3-07 integration tests: HTTP/2 fetch through the real
//! client (`spiral_network::Client`) against a loopback
//! hyper HTTP/2 server over TLS with ALPN `h2` selection —
//! the production shape (renderer client → ALPN → hyper
//! http2 sender → pooled reuse), exercised hermetically.
//!
//! The server records the negotiated request version, so a
//! silent HTTP/1.1 fallback (or a plaintext downgrade) fails
//! these tests instead of passing quietly.

mod common;

use std::convert::Infallible;
use std::net::IpAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::FixedResolver;
use http_body_util::BodyExt as _;
use hyper::body::{Bytes, Incoming};
use hyper::server::conn::http2;
use hyper::{Request, Response, Version};
use hyper_util::rt::{TokioExecutor, TokioIo};
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use spiral_net::TlsConnector;
use spiral_network::Client;

/// One request as the h2 server saw it.
struct RecordedH2 {
    method: String,
    path: String,
    version: Version,
    body: Vec<u8>,
}

/// A loopback h2 server plus its observations.
struct H2Server {
    port: u16,
    requests: Arc<Mutex<Vec<RecordedH2>>>,
    accepts: Arc<AtomicUsize>,
}

impl H2Server {
    fn requests(&self) -> Vec<(String, String, Version, Vec<u8>)> {
        self.requests
            .lock()
            .expect("requests lock")
            .iter()
            .map(|r| (r.method.clone(), r.path.clone(), r.version, r.body.clone()))
            .collect()
    }

    fn accept_count(&self) -> usize {
        self.accepts.load(Ordering::SeqCst)
    }
}

#[allow(deprecated)] // ring provider pin, as in tls_client.rs
fn test_certs() -> (Arc<rustls::ServerConfig>, Vec<u8>) {
    let generated =
        rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).expect("rcgen cert");
    let cert_der = generated.cert.der().to_vec();
    let key_der = generated.signing_key.serialize_der();
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut server = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("server versions")
        .with_no_client_auth()
        .with_single_cert(
            vec![CertificateDer::from(cert_der.clone())],
            PrivateKeyDer::try_from(key_der).expect("key"),
        )
        .expect("server cert");
    // Force HTTP/2: the server selects `h2` whenever offered.
    server.alpn_protocols = vec![b"h2".to_vec()];
    (Arc::new(server), cert_der)
}

async fn start_h2_server(config: Arc<rustls::ServerConfig>) -> H2Server {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .expect("bind h2 server");
    let port = listener.local_addr().expect("addr").port();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let accepts = Arc::new(AtomicUsize::new(0));
    let recorded = Arc::clone(&requests);
    let accept_counter = Arc::clone(&accepts);
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                return;
            };
            accept_counter.fetch_add(1, Ordering::SeqCst);
            let acceptor = tokio_rustls::TlsAcceptor::from(Arc::clone(&config));
            let recorded = Arc::clone(&recorded);
            tokio::spawn(async move {
                let Ok(tls) = acceptor.accept(stream).await else {
                    return;
                };
                let service = hyper::service::service_fn(move |req: Request<Incoming>| {
                    let recorded = Arc::clone(&recorded);
                    async move {
                        let method = req.method().to_string();
                        let path = req.uri().path().to_string();
                        let version = req.version();
                        let body = req
                            .into_body()
                            .collect()
                            .await
                            .map(|c| c.to_bytes().to_vec())
                            .unwrap_or_default();
                        let is_echo = path == "/echo";
                        recorded.lock().expect("requests lock").push(RecordedH2 {
                            method: method.clone(),
                            path: path.clone(),
                            version,
                            body: body.clone(),
                        });
                        let payload = if is_echo {
                            Bytes::from(body)
                        } else {
                            Bytes::from_static(b"hello h2")
                        };
                        let response = Response::builder()
                            .header("content-type", "text/plain")
                            .header("x-http2-server", "yes")
                            .body(http_body_util::Full::new(payload))
                            .expect("response builds");
                        Ok::<_, Infallible>(response)
                    }
                });
                if let Err(e) = http2::Builder::new(TokioExecutor::new())
                    .serve_connection(TokioIo::new(tls), service)
                    .await
                {
                    eprintln!("h2 server connection ended: {e}");
                }
            });
        }
    });
    H2Server {
        port,
        requests,
        accepts,
    }
}

fn h2_client(root_der: Vec<u8>) -> Client<FixedResolver> {
    let connector = TlsConnector::with_root_certificates([root_der]).expect("client connector");
    Client::with_tls_connector(FixedResolver(IpAddr::from([127, 0, 0, 1])), connector)
}

#[tokio::test]
async fn https_get_over_http2() {
    let (server_config, root_der) = test_certs();
    let server = start_h2_server(server_config).await;
    let client = h2_client(root_der);

    let url = format!("https://localhost:{}/path?q=1", server.port);
    let response = tokio::time::timeout(Duration::from_secs(10), client.get(&url))
        .await
        .expect("within deadline")
        .expect("h2 GET succeeds");
    assert_eq!(response.status, 200);
    assert_eq!(response.body, b"hello h2");
    assert_eq!(
        response.headers.get("x-http2-server").map(String::as_str),
        Some("yes")
    );

    let recorded = server.requests();
    assert_eq!(recorded.len(), 1, "one request expected: {recorded:?}");
    let (method, path, version, _) = &recorded[0];
    assert_eq!(method, "GET");
    assert_eq!(path, "/path");
    assert_eq!(
        *version,
        Version::HTTP_2,
        "server must see HTTP/2 (ALPN-selected), not an HTTP/1.1 fallback"
    );
}

#[tokio::test]
async fn https_post_echo_over_http2() {
    let (server_config, root_der) = test_certs();
    let server = start_h2_server(server_config).await;
    let client = h2_client(root_der);

    let url = format!("https://localhost:{}/echo", server.port);
    let response = tokio::time::timeout(Duration::from_secs(10), client.post(&url, b"ping body"))
        .await
        .expect("within deadline")
        .expect("h2 POST succeeds");
    assert_eq!(response.status, 200);
    assert_eq!(response.body, b"ping body");

    let recorded = server.requests();
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0].0, "POST");
    assert_eq!(recorded[0].2, Version::HTTP_2);
    assert_eq!(recorded[0].3, b"ping body");
}

#[tokio::test]
async fn http2_connection_is_pooled_and_reused() {
    let (server_config, root_der) = test_certs();
    let server = start_h2_server(server_config).await;
    let client = h2_client(root_der);

    // Two sequential GETs on one client: the second must reuse
    // the pooled HTTP/2 connection instead of dialling again.
    for _ in 0..2 {
        let url = format!("https://localhost:{}/again", server.port);
        let response = tokio::time::timeout(Duration::from_secs(10), client.get(&url))
            .await
            .expect("within deadline")
            .expect("h2 GET succeeds");
        assert_eq!(response.status, 200);
        assert_eq!(response.body, b"hello h2");
    }
    assert_eq!(
        server.accept_count(),
        1,
        "second GET must reuse the pooled h2 connection"
    );
    let recorded = server.requests();
    assert_eq!(recorded.len(), 2);
    assert!(recorded.iter().all(|r| r.2 == Version::HTTP_2));
}
