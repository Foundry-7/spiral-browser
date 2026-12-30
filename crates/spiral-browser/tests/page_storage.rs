//! Integration test: script-driven page storage across the
//! browser-mediated storage channel (M3-10).
//!
//! One page load writes `localStorage` from page script; a
//! reload reads it back through the same origin partition,
//! and a second loopback origin (a different port) sees nothing.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::time::{Duration, Instant};

use spiral_browser::{fixture_by_name, ShellApp, WindowConfig};

const WRITE_READ_SCRIPT: &str = "const app = document.getElementById('app');\
    const seen = localStorage.getItem('k');\
    if (seen === null) {\
        localStorage.setItem('k', 'persisted');\
        app.textContent = 'Stored';\
    } else {\
        app.textContent = 'Read ' + seen;\
    }";

const PEEK_SCRIPT: &str = "const seen = localStorage.getItem('k');\
    document.getElementById('app').textContent = seen === null ? 'None' : 'Leaked ' + seen;";

fn page_html(app_text: &str, script: &str) -> String {
    format!(
        "<html><head><title>Storage Fixture</title></head>\
         <body><div id=\"app\">{app_text}</div>\
         <script>{script}</script></body></html>"
    )
}

/// Loopback server serving one storage page. `/page` writes on
/// the first load and reads on later loads; `/peek` reports
/// whether any value is visible from this origin.
struct StorageServer {
    port: u16,
}

impl StorageServer {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind storage server");
        let port = listener.local_addr().expect("storage addr").port();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                let mut buf = [0u8; 4096];
                let mut received = Vec::new();
                while !received.windows(4).any(|w| w == b"\r\n\r\n") {
                    match stream.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => received.extend_from_slice(&buf[..n]),
                    }
                }
                let request = String::from_utf8_lossy(&received).into_owned();
                let path = request
                    .split_whitespace()
                    .nth(1)
                    .unwrap_or("/")
                    .split('?')
                    .next()
                    .unwrap_or("/");
                let body = match path {
                    "/page" => page_html("Original", WRITE_READ_SCRIPT),
                    "/peek" => page_html("Original", PEEK_SCRIPT),
                    _ => "<html><body>missing</body></html>".to_string(),
                };
                let response = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: text/html\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes());
            }
        });
        Self { port }
    }

    fn url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}{path}", self.port)
    }
}

fn expected_frame(html: impl AsRef<str>) -> spiral_render::SoftwareRenderer {
    let dom = spiral_fmt::parse_html(html.as_ref()).expect("parse expected page");
    spiral_browser::slice::render_dom_frame_view(
        &dom,
        &spiral_fmt::Stylesheet::default(),
        &spiral_browser::slice::RenderImages::default(),
        &spiral_browser::slice::PageView {
            width: 1024.0,
            height: 740.0,
            scroll_y: 0.0,
            scale: 1.0,
            fragment: None,
        },
    )
    .expect("render expected page")
    .renderer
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

/// Poll until the remote frame is presented (or fail with the
/// shell's state after the deadline).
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
fn page_script_local_storage_survives_reload_and_isolates_origins() {
    let origin_a = StorageServer::start();
    let origin_b = StorageServer::start();
    let mut app = shell();

    // First load: no value yet, so the page script stores one.
    app.navigate_to(&origin_a.url("/page"))
        .expect("navigate write");
    drive_until_presented(&mut app);
    assert_eq!(
        app.frame().pixels(),
        expected_frame(page_html("Stored", WRITE_READ_SCRIPT)).pixels(),
        "first page load must write localStorage from page script"
    );

    // Reload: the same origin reads the value the first load wrote.
    app.reload().expect("reload page");
    drive_until_presented(&mut app);
    assert_eq!(
        app.frame().pixels(),
        expected_frame(page_html("Read persisted", WRITE_READ_SCRIPT)).pixels(),
        "reload must read back the value stored by the first load"
    );

    // A different origin on another port sees its own empty storage.
    app.navigate_to(&origin_b.url("/peek"))
        .expect("navigate peek");
    drive_until_presented(&mut app);
    let expected = expected_frame(page_html("None", PEEK_SCRIPT));
    assert_eq!(
        app.frame().pixels(),
        expected.pixels(),
        "a second origin must not see the first origin's local storage"
    );
    let leaked = expected_frame(page_html("Leaked persisted", PEEK_SCRIPT));
    assert_ne!(
        app.frame().pixels(),
        leaked.pixels(),
        "control: a leaked value would change the presented frame"
    );
}
