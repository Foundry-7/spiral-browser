//! M2-10 integration tests: https through the rustls connector
//! against a loopback TLS server with a private CA (rcgen), plus
//! the negative verification case.

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::FixedResolver;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use spiral_net::TlsConnector;
use spiral_network::Client;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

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
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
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
