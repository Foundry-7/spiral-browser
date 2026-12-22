//! Integration test: classic page scripts run in the
//! renderer process and their DOM mutations are what the
//! shell presents (M3-24, wave I-4).
//!
//! Drives the shell's own navigate path headless against a
//! loopback routing server. The page's external script (in
//! `<head>`) runs first, then the inline script: element
//! lookup, text/attribute mutation, element creation and
//! insertion, a `DOMContentLoaded` listener, and a 0ms
//! timer. The presented frame must pixel-match rendering
//! the statically mutated page, and the server must have
//! seen the external script fetched through the renderer.
//! A second page under `Content-Security-Policy:
//! script-src 'none'` must present its original pixels:
//! the inline script never runs.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use spiral_browser::{fixture_by_name, render_html_frame, ShellApp, WindowConfig};

const INLINE_SCRIPT: &str = "const app = document.getElementById('app');\
    const h = document.createElement('h2');\
    h.textContent = 'Inserted';\
    h.setAttribute('data-seen', app.textContent);\
    document.body.appendChild(h);\
    app.textContent = 'Scripted';\
    document.addEventListener('DOMContentLoaded', () => { \
    document.getElementById('ext').textContent = 'DCL'; });\
    setTimeout(() => { document.getElementById('app').textContent = 'Timer'; }, 0);";

const EXTERNAL_JS: &str = "document.getElementById('ext').textContent = 'External';";

fn page_html(app_text: &str, ext_text: &str, inserted: bool) -> String {
    let heading = if inserted {
        "<h2 data-seen=\"Original\">Inserted</h2>"
    } else {
        ""
    };
    format!(
        "<html><head><title>Script Fixture</title>\
         <script src=\"/app.js\"></script></head>\
         <body><div id=\"app\">{app_text}</div>\
         <div id=\"ext\">{ext_text}</div>\
         <script>{INLINE_SCRIPT}</script>{heading}</body></html>"
    )
}

const CSP_HTML: &str = "<html><head><title>CSP Fixture</title></head>\
    <body><div id=\"app\">Original</div>\
    <script>document.getElementById('app').textContent = 'Blocked';</script>\
    </body></html>";

const CSP_BLOCKED_HTML: &str = "<html><head><title>CSP Fixture</title></head>\
    <body><div id=\"app\">Blocked</div>\
    <script>document.getElementById('app').textContent = 'Blocked';</script>\
    </body></html>";

/// Loopback server routing by path and recording every
/// requested path (the external-script fetch is part of
/// the evidence).
struct RoutingServer {
    port: u16,
    paths: Arc<Mutex<Vec<String>>>,
}

impl RoutingServer {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind routing server");
        let port = listener.local_addr().expect("routing addr").port();
        let paths = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&paths);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                let mut buf = [0u8; 4096];
                let mut received: Vec<u8> = Vec::new();
                let mut header_done = false;
                while !header_done {
                    match stream.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            received.extend_from_slice(&buf[..n]);
                            header_done = received.windows(4).any(|w| w == b"\r\n\r\n");
                        }
                    }
                }
                let request = String::from_utf8_lossy(&received).into_owned();
                let path = request
                    .split_whitespace()
                    .nth(1)
                    .unwrap_or("/")
                    .split('?')
                    .next()
                    .unwrap_or("/")
                    .to_string();
                recorded.lock().expect("paths lock").push(path.clone());
                let (body, content_type, extra) = match path.as_str() {
                    "/app.js" => (EXTERNAL_JS.to_string(), "text/javascript", String::new()),
                    "/csp" => (
                        CSP_HTML.to_string(),
                        "text/html",
                        "content-security-policy: script-src 'none'\r\n".to_string(),
                    ),
                    "/page" => (
                        page_html("Original", "ExternalOriginal", false),
                        "text/html",
                        String::new(),
                    ),
                    _ => (String::new(), "text/plain", String::new()),
                };
                let response = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: {content_type}\r\ncontent-length: {}\r\nconnection: close\r\n{extra}\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes());
            }
        });
        Self { port, paths }
    }

    fn url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}{path}", self.port)
    }

    fn saw(&self, path: &str) -> bool {
        self.paths
            .lock()
            .expect("paths lock")
            .iter()
            .any(|seen| seen == path)
    }
}

fn shell() -> ShellApp {
    let alpha = fixture_by_name("alpha").expect("alpha fixture");
    ShellApp::new(
        WindowConfig {
            ephemeral: true,
            ..WindowConfig::default()
        },
        alpha,
    )
    .expect("shell app")
}

/// Poll until the remote frame is presented (or the deadline
/// passes, which fails the test with the shell's state).
fn drive_until_presented(app: &mut ShellApp) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !app.poll_renderer() {
        assert!(
            app.navigation_error().is_none(),
            "navigation failed: {:?}",
            app.navigation_error()
        );
        assert!(
            Instant::now() < deadline,
            "timed out waiting for renderer frame (pending: {:?})",
            app.current_url()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn page_scripts_run_in_renderer_and_mutate_the_presented_frame() {
    let server = RoutingServer::start();
    let mut app = shell();
    app.navigate_to(&server.url("/page")).expect("navigate");

    drive_until_presented(&mut app);

    assert!(
        server.saw("/app.js"),
        "external script must be fetched through the renderer client; saw: {:?}",
        server.paths.lock().expect("paths lock")
    );
    let expected_html = page_html("Timer", "DCL", true);
    let expected = render_html_frame(&expected_html, "http://fixture/")
        .expect("render statically mutated page");
    assert_eq!(
        app.frame().pixels(),
        expected.pixels(),
        "presented frame must show the script-mutated page (timer text, insert, DCL)"
    );
    let original = render_html_frame(
        &page_html("Original", "ExternalOriginal", false),
        "http://fixture/",
    )
    .expect("render original page");
    assert_ne!(
        app.frame().pixels(),
        original.pixels(),
        "presented frame must differ from the unscripted page"
    );
}

#[test]
fn csp_script_src_none_blocks_inline_page_script() {
    let server = RoutingServer::start();
    let mut app = shell();
    app.navigate_to(&server.url("/csp")).expect("navigate");

    drive_until_presented(&mut app);

    let expected =
        render_html_frame(CSP_HTML, "http://fixture/").expect("render CSP page as served");
    assert_eq!(
        app.frame().pixels(),
        expected.pixels(),
        "CSP script-src 'none' must leave the original page presented"
    );
    let blocked =
        render_html_frame(CSP_BLOCKED_HTML, "http://fixture/").expect("render mutated page");
    assert_ne!(
        app.frame().pixels(),
        blocked.pixels(),
        "control: had the script run, the frame would show its text"
    );
}
