//! M2-10 integration tests: https through the rustls connector
//! against a loopback TLS server with a private CA (rcgen), plus
//! the negative verification case.

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::FixedResolver;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use spiral_net::TlsConnector;
use spiral_network::websocket::compute_accept_key;
use spiral_network::Client;
use std::net::IpAddr;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

/// Build a loopback TLS server config from a fresh rcgen cert
/// for `localhost`; returns (server config, cert DER).
#[allow(deprecated)] // ring provider pin, as in spiral-net's tls.rs
fn test_certs() -> (Arc<rustls::ServerConfig>, Vec<u8>) {
    let generated =
        rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).expect("rcgen cert");
    let cert_der = generated.cert.der().to_vec();
    let key_der = generated.signing_key.serialize_der();
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let server = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("server versions")
        .with_no_client_auth()
        .with_single_cert(
            vec![CertificateDer::from(cert_der.clone())],
            PrivateKeyDer::try_from(key_der).expect("key"),
        )
        .expect("server cert");
    (Arc::new(server), cert_der)
}

async fn spawn_tls_server(config: Arc<rustls::ServerConfig>, body: &'static str) -> u16 {
    spawn_tls_server_on("127.0.0.1", 0, config, body).await
}

async fn spawn_tls_server_on(
    bind_ip: &str,
    bind_port: u16,
    config: Arc<rustls::ServerConfig>,
    body: &'static str,
) -> u16 {
    let listener = tokio::net::TcpListener::bind((bind_ip, bind_port))
        .await
        .expect("bind tls server");
    let port = listener.local_addr().expect("addr").port();
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                return;
            };
            let acceptor = tokio_rustls::TlsAcceptor::from(Arc::clone(&config));
            let body = body.to_string();
            tokio::spawn(async move {
                let Ok(tls) = acceptor.accept(stream).await else {
                    return;
                };
                let mut reader = BufReader::new(tls);
                loop {
                    let mut head = Vec::new();
                    let Ok(n) = reader.read_until(b'\n', &mut head).await else {
                        return;
                    };
                    if n == 0 {
                        return;
                    }
                    // Consume headers to the blank line.
                    if head == b"\r\n" || head == b"\n" {
                        let response = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{}",
                            body.len(),
                            body
                        );
                        if reader.write_all(response.as_bytes()).await.is_err() {
                            return;
                        }
                        let _ = reader.flush().await;
                        continue;
                    }
                }
            });
        }
    });
    port
}

fn https_client(port: u16, root_der: Vec<u8>) -> (Client<FixedResolver>, String) {
    let connector = TlsConnector::with_root_certificates([root_der]).expect("client connector");
    (
        Client::with_tls_connector(
            FixedResolver(std::net::IpAddr::from([127, 0, 0, 1])),
            connector,
        ),
        format!("https://localhost:{port}/"),
    )
}

#[tokio::test]
async fn https_get_succeeds_against_private_ca() {
    let (server_config, root_der) = test_certs();
    let port = spawn_tls_server(server_config, "secure hello").await;
    let (client, url) = https_client(port, root_der);
    let response = tokio::time::timeout(Duration::from_secs(10), client.get(&url))
        .await
        .expect("within deadline")
        .expect("https GET verifies");
    assert_eq!(response.status, 200);
    assert_eq!(response.body, b"secure hello");
}

#[tokio::test]
async fn https_get_fails_with_untrusted_ca() {
    let (server_config, root_der) = test_certs();
    let port = spawn_tls_server(server_config, "secure hello").await;
    // A different, unrelated trust root: verification must fail
    // and there must be no plaintext fallback.
    let (_other_config, other_root) = test_certs();
    let _ = root_der;
    let (client, url) = https_client(port, other_root);
    let result = tokio::time::timeout(Duration::from_secs(10), client.get(&url)).await;
    match result {
        Ok(Err(e)) => {
            let msg = e.to_string();
            assert!(msg.contains("TLS"), "got: {msg}");
        }
        Ok(Ok(response)) => panic!("untrusted CA must fail, got status {}", response.status),
        Err(_) => panic!("handshake failure must surface promptly, not hang"),
    }
}

#[tokio::test]
async fn https_get_fails_on_name_mismatch() {
    let (server_config, root_der) = test_certs();
    let port = spawn_tls_server(server_config, "secure hello").await;
    let connector = TlsConnector::with_root_certificates([root_der]).expect("client connector");
    let client = Client::with_tls_connector(
        FixedResolver(std::net::IpAddr::from([127, 0, 0, 1])),
        connector,
    );
    // Cert is for `localhost`; dialling `example.com` (pinned to
    // loopback by the resolver) must fail name verification.
    let result = tokio::time::timeout(
        Duration::from_secs(10),
        client.get(&format!("https://example.com:{port}/")),
    )
    .await
    .expect("within deadline");
    assert!(result.is_err(), "name mismatch must fail verification");
}

/// Consumer-level surface check for `spiral-net`'s TLS helpers:
/// `spiral-network` is their real caller, so they are exercised
/// from here as well as in `spiral-net`'s own tests.
#[test]
fn tls_helpers_from_consumer_crate() {
    use spiral_net::tls::{build_client_config, server_name_for_host, webpki_client_config};

    let (_config, root_der) = test_certs();
    let built = build_client_config([root_der]).expect("config from test root");
    assert_eq!(
        built.alpn_protocols,
        vec![b"h2".to_vec(), b"http/1.1".to_vec()]
    );
    assert!(build_client_config(Vec::<Vec<u8>>::new()).is_err());

    let webpki = webpki_client_config().expect("webpki config");
    assert_eq!(
        webpki.alpn_protocols,
        vec![b"h2".to_vec(), b"http/1.1".to_vec()]
    );

    assert!(server_name_for_host("example.com").is_ok());
    assert!(server_name_for_host("127.0.0.1").is_ok());
    assert!(server_name_for_host("[::1]").is_ok());
    assert!(server_name_for_host("").is_err());
}

/// A resolver returning a fixed address list for every host
/// (M3-47 fallback tests: a broken first address, a good
/// second).
struct MultiResolver(Vec<IpAddr>);

impl spiral_net::Resolver for MultiResolver {
    fn resolve(
        &self,
        _domain: &str,
    ) -> impl std::future::Future<Output = spiral_core::Result<Vec<IpAddr>>> + Send {
        let addresses = self.0.clone();
        async move { Ok(addresses) }
    }
}

/// A plaintext server on `ip:port`: accepts, reads a little,
/// answers plaintext HTTP and closes — a TLS ClientHello sent
/// here fails the handshake, as it would against a broken
/// middlebox node.
async fn spawn_garbage_server(bind_ip: &str, bind_port: u16) {
    let listener = tokio::net::TcpListener::bind((bind_ip, bind_port))
        .await
        .expect("bind garbage server");
    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                return;
            };
            tokio::spawn(async move {
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf).await;
                let _ = stream
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
                    .await;
                let _ = stream.flush().await;
            });
        }
    });
}

/// A TLS WebSocket server: completes the RFC 6455 handshake
/// (optionally advertising HSTS), then discards frames until
/// the client goes away.
async fn spawn_tls_ws_server_on(
    bind_ip: &str,
    bind_port: u16,
    config: Arc<rustls::ServerConfig>,
    advertise_sts: bool,
) -> u16 {
    let listener = tokio::net::TcpListener::bind((bind_ip, bind_port))
        .await
        .expect("bind tls ws server");
    let port = listener.local_addr().expect("addr").port();
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                return;
            };
            let acceptor = tokio_rustls::TlsAcceptor::from(Arc::clone(&config));
            tokio::spawn(async move {
                let Ok(tls) = acceptor.accept(stream).await else {
                    return;
                };
                let mut reader = BufReader::new(tls);
                let mut head = String::new();
                loop {
                    let mut line = String::new();
                    match reader.read_line(&mut line).await {
                        Ok(0) | Err(_) => return,
                        Ok(_) => {
                            head.push_str(&line);
                            if line == "\r\n" {
                                break;
                            }
                        }
                    }
                }
                let key = head.lines().find_map(|l| {
                    let (name, value) = l.split_once(':')?;
                    if name.trim().eq_ignore_ascii_case("sec-websocket-key") {
                        Some(value.trim().to_string())
                    } else {
                        None
                    }
                });
                let Some(key) = key else { return };
                let accept = compute_accept_key(&key);
                let sts = if advertise_sts {
                    "Strict-Transport-Security: max-age=3600; includeSubDomains\r\n"
                } else {
                    ""
                };
                let response = format!(
                    "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n{sts}\r\n"
                );
                if reader.write_all(response.as_bytes()).await.is_err() {
                    return;
                }
                let _ = reader.flush().await;
                let mut buf = [0u8; 4096];
                loop {
                    match reader.read(&mut buf).await {
                        Ok(0) | Err(_) => return,
                        Ok(_) => {}
                    }
                }
            });
        }
    });
    port
}

fn tls_client_for(resolver: MultiResolver, root_der: Vec<u8>) -> Client<MultiResolver> {
    let connector = TlsConnector::with_root_certificates([root_der]).expect("client connector");
    Client::with_tls_connector(resolver, connector)
}

#[tokio::test]
async fn https_falls_back_to_next_address_after_tls_failure() {
    // M3-47 item 4: the first address accepts TCP then fails
    // TLS (plaintext garbage); the race winner is that address,
    // and the dial must fall through to the second address
    // instead of failing the request.
    let (server_config, root_der) = test_certs();
    let port = spawn_tls_server_on("::1", 0, server_config, "secure hello").await;
    spawn_garbage_server("127.0.0.1", port).await;
    let client = tls_client_for(
        MultiResolver(vec![
            IpAddr::from([127, 0, 0, 1]),
            IpAddr::from([0, 0, 0, 0, 0, 0, 0, 1]),
        ]),
        root_der,
    );
    let url = format!("https://localhost:{port}/");
    let response = tokio::time::timeout(Duration::from_secs(10), client.get(&url))
        .await
        .expect("within deadline")
        .expect("second address serves after the first fails TLS");
    assert_eq!(response.status, 200);
    assert_eq!(response.body, b"secure hello");
}

#[tokio::test]
async fn wss_falls_back_to_next_address_after_tls_failure() {
    // M3-47 item 4 for WebSocket dials: same broken-first
    // shape over `wss`.
    let (server_config, root_der) = test_certs();
    let port = spawn_tls_ws_server_on("::1", 0, server_config, false).await;
    spawn_garbage_server("127.0.0.1", port).await;
    let client = tls_client_for(
        MultiResolver(vec![
            IpAddr::from([127, 0, 0, 1]),
            IpAddr::from([0, 0, 0, 0, 0, 0, 0, 1]),
        ]),
        root_der,
    );
    let url = format!("wss://localhost:{port}/chat");
    let mut socket = tokio::time::timeout(Duration::from_secs(10), client.connect_websocket(&url))
        .await
        .expect("within deadline")
        .expect("second address serves after the first fails TLS");
    socket.close().await.expect("close");
}

#[tokio::test]
async fn wss_handshake_records_hsts() {
    // M3-47 item 3: a Strict-Transport-Security header on the
    // wss handshake response is recorded exactly like one on
    // an https response — a later http:// URL for the host
    // upgrades.
    let (server_config, root_der) = test_certs();
    let port = spawn_tls_ws_server_on("127.0.0.1", 0, server_config, true).await;
    let connector = TlsConnector::with_root_certificates([root_der]).expect("client connector");
    let client = Client::with_tls_connector(FixedResolver(IpAddr::from([127, 0, 0, 1])), connector);
    let url = format!("wss://localhost:{port}/chat");
    let mut socket = tokio::time::timeout(Duration::from_secs(10), client.connect_websocket(&url))
        .await
        .expect("within deadline")
        .expect("wss handshake");
    assert!(
        socket
            .handshake_headers()
            .iter()
            .any(|(name, value)| name == "strict-transport-security"
                && value.contains("max-age=3600")),
        "handshake headers surfaced: {:?}",
        socket.handshake_headers()
    );
    socket.close().await.expect("close");
    assert_eq!(
        client.hsts_upgrade_target(&format!("http://localhost:{port}/chat")),
        Some(format!("https://localhost:{port}/chat")),
        "wss STS recorded into the HSTS store"
    );
}
