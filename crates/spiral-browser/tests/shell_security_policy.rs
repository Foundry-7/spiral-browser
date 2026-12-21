//! Integration test: the M2-11 security-policy suite on the
//! navigation path the shell actually drives (M3-22, wave I-3).
//!
//! The renderer process fetches under a per-document
//! `SecurityContext`: a preloaded per-profile HSTS store
//! upgrades `http://` navigations to `https://` before any
//! plain-HTTP request is sent, and the document context built
//! from response headers + `<meta>` policies governs later
//! fetches through the same client (mixed content and CSP
//! refusals happen before dialling).

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use spiral_browser::{fixture_by_name, ShellApp, WindowConfig};
use spiral_core::Url;
use spiral_net::DnsResolver;
use spiral_network::policy::{encode_hsts_snapshot, parse_hsts, HstsStore};
use spiral_network::{document_security_context, Client, ResponseSecurityHeaders};

const PAGE_HTML: &str = "<html><head><title>Sec Fixture</title></head>\
    <body><p>secure-ish content</p></body></html>";

/// Loopback server recording the first bytes of every
/// connection; plain HTTP requests get the fixture page, other
/// connections (e.g. a TLS ClientHello after an HSTS upgrade)
/// are recorded and closed.
struct RecordingServer {
    port: u16,
    connections: Arc<Mutex<Vec<Vec<u8>>>>,
}

impl RecordingServer {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind recording server");
        let port = listener.local_addr().expect("addr").port();
        let connections = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&connections);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
                let mut buf = vec![0u8; 8192];
                // One read is enough evidence of scheme: a plain
                // GET request line or a TLS ClientHello record.
                let received: Vec<u8> = match stream.read(&mut buf) {
                    Ok(n) => buf[..n].to_vec(),
                    Err(_) => Vec::new(),
                };
                recorded.lock().expect("lock").push(received.clone());
                if received.starts_with(b"GET ") {
                    let response = format!(
                        "HTTP/1.1 200 OK\r\ncontent-type: text/html\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                        PAGE_HTML.len(),
                        PAGE_HTML
                    );
                    let _ = stream.write_all(response.as_bytes());
                }
            }
        });
        Self { port, connections }
    }

    fn url(&self, path: &str, scheme: &str) -> String {
        format!("{scheme}://127.0.0.1:{}{path}", self.port)
    }

    fn plain_gets(&self) -> usize {
        self.connections
            .lock()
            .expect("lock")
            .iter()
            .filter(|bytes| bytes.starts_with(b"GET "))
            .count()
    }

    fn connection_count(&self) -> usize {
        self.connections.lock().expect("lock").len()
    }

    fn first_byte(&self) -> Option<u8> {
        self.connections
            .lock()
            .expect("lock")
            .first()
            .and_then(|bytes| bytes.first().copied())
    }
}

fn unix_now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Drive polls until no navigation is in flight (presented or
/// failed), returning whether a frame was presented.
fn drive_until_settled(app: &mut ShellApp) -> bool {
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut presented = false;
    while app.navigation_in_flight() {
        presented = app.poll_renderer() || presented;
        assert!(
            Instant::now() < deadline,
            "timed out waiting for navigation to settle"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    presented
}

fn profile_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("spiral-sec-test-{}-{label}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("profile dir");
    dir
}

fn shell_with_profile(dir: &Path) -> ShellApp {
    let alpha = fixture_by_name("alpha").expect("alpha fixture");
    ShellApp::new(
        WindowConfig {
            history_dir: Some(dir.to_path_buf()),
            ephemeral: false,
            ..WindowConfig::default()
        },
        alpha,
    )
    .expect("shell app")
}

/// Seed the per-profile HSTS snapshot the renderer preloads:
/// `127.0.0.1` with a year-long policy.
fn seed_hsts_store(dir: &Path) {
    let mut store = HstsStore::new();
    store.store(
        "127.0.0.1",
        parse_hsts("max-age=31536000").expect("valid hsts"),
        Duration::ZERO,
    );
    let entries = store.snapshot(Duration::ZERO, unix_now_secs());
    std::fs::write(dir.join("hsts.txt"), encode_hsts_snapshot(&entries))
        .expect("seed hsts snapshot");
}

#[test]
fn seeded_hsts_store_upgrades_http_navigation_to_https() {
    let server = RecordingServer::start();
    let dir = profile_dir("seeded");
    seed_hsts_store(&dir);

    let mut app = shell_with_profile(&dir);
    let presented = drive_after(&mut app, &server.url("/page", "http"));

    assert!(
        !presented,
        "https upgrade against the plain server cannot present a frame"
    );
    assert!(
        app.navigation_error().is_some(),
        "navigation should fail at the TLS dial, got presented frame"
    );
    assert_eq!(
        server.plain_gets(),
        0,
        "no plain-HTTP request may be sent for an HSTS host"
    );
    assert_eq!(
        server.first_byte(),
        Some(0x16),
        "the only connection should start with a TLS ClientHello record"
    );
    drop(app);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn without_seeded_store_http_navigation_succeeds() {
    let server = RecordingServer::start();
    let dir = profile_dir("plain");

    let mut app = shell_with_profile(&dir);
    let presented = drive_after(&mut app, &server.url("/page", "http"));

    assert!(
        presented,
        "plain http navigation should present: {:?}",
        app.navigation_error()
    );
    assert!(server.plain_gets() >= 1, "control: the server saw the GET");
    drop(app);
    let _ = std::fs::remove_dir_all(&dir);
}

fn drive_after(app: &mut ShellApp, url: &str) -> bool {
    app.navigate_to(url).expect("navigate");
    drive_until_settled(app)
}

#[tokio::test]
async fn document_context_refuses_mixed_content_and_csp_subresources() {
    let server_a = RecordingServer::start();
    let server_b = RecordingServer::start();

    let mut resolver = DnsResolver::new();
    resolver.init().expect("dns");
    let client = Client::new(resolver);

    // The context a renderer installs after an https document
    // answering `default-src 'self'`.
    let document = Url::parse(&server_a.url("/", "https")).expect("document url");
    let headers = ResponseSecurityHeaders::collect(&[(
        "Content-Security-Policy".to_string(),
        "default-src 'self'".to_string(),
    )]);
    client.set_security_context(Some(document_security_context(
        &document,
        &headers,
        &[],
        None,
    )));

    // Mixed content: http subresource of an https document is
    // refused before dialling (server B sees nothing).
    let mixed = match client.get(&server_b.url("/x", "http")).await {
        Ok(_) => panic!("mixed content must be refused"),
        Err(err) => err,
    };
    assert!(
        mixed.to_string().to_lowercase().contains("mixed"),
        "expected a mixed-content refusal, got: {mixed}"
    );
    assert_eq!(server_b.connection_count(), 0, "mixed fetch dialled");

    // CSP: cross-origin https subresource refused by
    // `default-src 'self'` before dialling.
    let blocked = match client.get(&server_b.url("/x", "https")).await {
        Ok(_) => panic!("CSP must refuse the cross-origin fetch"),
        Err(err) => err,
    };
    assert!(
        blocked.to_string().contains("Content-Security-Policy"),
        "expected a CSP refusal, got: {blocked}"
    );
    assert_eq!(server_b.connection_count(), 0, "CSP fetch dialled");

    // A meta-delivered `default-src 'none'` refuses even the
    // same-origin https fetch.
    client.set_security_context(Some(document_security_context(
        &document,
        &ResponseSecurityHeaders::default(),
        &["default-src 'none'".to_string()],
        None,
    )));
    let meta_blocked = match client.get(&server_a.url("/x", "https")).await {
        Ok(_) => panic!("meta CSP must refuse the fetch"),
        Err(err) => err,
    };
    assert!(
        meta_blocked.to_string().contains("Content-Security-Policy"),
        "expected a meta CSP refusal, got: {meta_blocked}"
    );
    assert_eq!(server_a.connection_count(), 0, "meta-CSP fetch dialled");
}
