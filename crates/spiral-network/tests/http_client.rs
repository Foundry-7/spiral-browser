//! Integration tests for the M1-03 HTTP/1.1 client surface.
//!
//! Every test runs against a server bound to `127.0.0.1` on an
//! ephemeral port inside the test — no external network reachability
//! is required. The tests preserve the intent of the Phase 1 stub
//! suite (status/body/error cases) but assert against real wire
//! behaviour: real status codes, real headers, real bodies.

use std::io::{Read, Write};
use std::net::{IpAddr, SocketAddr, TcpListener};

use spiral_net::{DnsResolver, Resolver};
use spiral_network::Client;

/// A resolver that returns a fixed address for every host. Tests bind
/// a loopback server on an ephemeral port and point the client at it
/// by resolving every host to `127.0.0.1` — the port comes from the
/// URL, so the server is reached without any real DNS.
struct FixedResolver(pub IpAddr);

impl Resolver for FixedResolver {
    fn resolve(
        &self,
        _domain: &str,
    ) -> impl std::future::Future<Output = spiral_core::Result<Vec<IpAddr>>> + Send {
        let ip = self.0;
        async move { Ok(vec![ip]) }
    }
}

/// Spawn a one-shot HTTP server on `127.0.0.1` (ephemeral port).
///
/// `response` is the raw HTTP response written verbatim. Returns the
/// port the server is listening on. The server thread accepts one
/// connection, reads the request (until the peer half-closes or the
/// buffer fills), writes `response`, and exits. Requests are
/// `Connection: close`, so a single exchange per connection is the
/// contract.
fn spawn_server(response: &'static str) -> u16 {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind loopback server");
    let port = listener.local_addr().expect("local addr").port();
    std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let mut buf = [0u8; 8192];
            let _ = stream.read(&mut buf);
            let _ = stream.write_all(response.as_bytes());
            let _ = stream.flush();
        }
    });
    port
}

fn loopback_client() -> Client<FixedResolver> {
    Client::new(FixedResolver(IpAddr::from([127, 0, 0, 1])))
}

#[tokio::test]
async fn client_get_returns_real_status_headers_and_body() {
    let port = spawn_server(
        "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello",
    );
    let url = format!("http://127.0.0.1:{port}/");
    let response = loopback_client()
        .get(&url)
        .await
        .expect("GET against loopback server");
    assert_eq!(response.status, 200);
    assert_eq!(response.body, b"hello");
    assert_eq!(
        response.headers.get("content-type").map(String::as_str),
        Some("text/plain")
    );
}

#[tokio::test]
async fn client_get_passes_through_non_200_status() {
    let port = spawn_server(
        "HTTP/1.1 404 Not Found\r\nContent-Length: 9\r\nConnection: close\r\n\r\nnot found",
    );
    let url = format!("http://127.0.0.1:{port}/missing");
    let response = loopback_client()
        .get(&url)
        .await
        .expect("404 is a faithful wire response, not an error");
    assert_eq!(response.status, 404);
    assert_eq!(response.body, b"not found");
}

#[tokio::test]
async fn client_post_returns_real_response() {
    let port =
        spawn_server("HTTP/1.1 201 Created\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok");
    let url = format!("http://127.0.0.1:{port}/api");
    let response = loopback_client()
        .post(&url, b"{}")
        .await
        .expect("POST against loopback server");
    assert_eq!(response.status, 201);
    assert_eq!(response.body, b"ok");
}

#[tokio::test]
async fn client_connect_failure_surfaces_as_error() {
    // Bind then drop a listener to obtain a port nothing accepts on.
    let port = {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind probe");
        listener.local_addr().expect("local addr").port()
    };
    let url = format!("http://127.0.0.1:{port}/");
    let result = loopback_client().get(&url).await;
    assert!(result.is_err(), "refused connection must surface as error");
}

#[tokio::test]
async fn client_holds_resolver_by_generic_bound() {
    fn _check_takes_resolver<R: Resolver>(r: R) -> Client<R> {
        Client::new(r)
    }
    let resolver = DnsResolver::new();
    let _client = _check_takes_resolver(resolver);
}

#[tokio::test]
async fn client_rejects_non_http_scheme() {
    let client = loopback_client();
    let result = client.get("ftp://example.com").await;
    assert!(result.is_err(), "non-http URL must be rejected");
}

#[tokio::test]
async fn client_rejects_https_explicitly() {
    let client = loopback_client();
    let result = client.get("https://example.com/").await;
    let msg = result.err().expect("https must be rejected").to_string();
    assert!(msg.contains("not supported yet"), "got: {msg}");
}

#[tokio::test]
async fn client_user_agent_defaults_to_package_version() {
    let client = loopback_client();
    let ua = client.user_agent();
    assert!(ua.starts_with("SpiralBrowser/"), "got UA: {ua}");
}

#[tokio::test]
async fn client_user_agent_can_be_overridden() {
    let client = Client::with_user_agent(
        FixedResolver(IpAddr::from([127, 0, 0, 1])),
        "spiral-test/0.0.0",
    );
    assert_eq!(client.user_agent(), "spiral-test/0.0.0");
}

#[tokio::test]
async fn client_resolver_accessor_returns_same_resolver() {
    let client = loopback_client();
    let ips = client
        .resolver()
        .resolve("anything.test")
        .await
        .expect("fixed resolver resolves");
    assert_eq!(ips, vec![IpAddr::from([127, 0, 0, 1])]);
}

#[tokio::test]
async fn client_takes_resolver_by_value() {
    let resolver = FixedResolver(IpAddr::from([127, 0, 0, 1]));
    let _client: Client<FixedResolver> = Client::new(resolver);
}

// ---------------------------------------------------------------------------
// `HttpClient` (Phase 1 hello-world surface) — now dialling for real
// over the system resolver. Loopback-only, like the rest of the suite.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn http_client_get_after_init_returns_wire_response() {
    use spiral_network::HttpClient;
    let port = spawn_server("HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nhi");
    let url = format!("http://127.0.0.1:{port}/");
    let mut client = HttpClient::new();
    client.init().expect("init");
    let response = client.get(&url).await.expect("GET returns 200");
    assert_eq!(response.status, 200);
    assert_eq!(response.body, b"hi");
}

#[tokio::test]
async fn http_client_post_after_init_returns_wire_response() {
    use spiral_network::HttpClient;
    let port = spawn_server("HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
    let url = format!("http://127.0.0.1:{port}/api");
    let mut client = HttpClient::new();
    client.init().expect("init");
    let response = client.post(&url, b"{}").await.expect("POST returns 200");
    assert_eq!(response.status, 200);
    assert!(response.body.is_empty());
}

#[tokio::test]
async fn http_client_get_before_init_errors() {
    use spiral_network::HttpClient;
    let client = HttpClient::new();
    assert!(client.get("http://127.0.0.1/").await.is_err());
}

#[tokio::test]
async fn http_response_with_status_sets_status() {
    use spiral_network::HttpResponse;
    let r = HttpResponse::with_status(404);
    assert_eq!(r.status, 404);
    assert!(r.body.is_empty());
}

#[tokio::test]
async fn loopback_addr_helper_round_trips() {
    // Hermetic-evidence sanity: a freshly bound loopback listener
    // reports a 127.0.0.1 address on an ephemeral port.
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind");
    let addr: SocketAddr = listener.local_addr().expect("local addr");
    assert!(addr.ip().is_loopback());
    assert_ne!(addr.port(), 0);
}
