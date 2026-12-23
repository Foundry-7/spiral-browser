//! Integration test: the page's own `<style>` rules reach
//! layout and paint, in document order (M3-50).
//!
//! Drives the shell through real renderer processes against a
//! loopback server. A `media` the engine cannot evaluate yet
//! and an `@media` rule never apply by accident, the document
//! CSP (`style-src`) decides whether a style block applies,
//! and styles a page script adds or changes before the first
//! paint count. Pixel checks use a body background, the same
//! end-to-end style proof as the slice's own unit test.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::time::{Duration, Instant};

use spiral_browser::{fixture_by_name, ShellApp, WindowConfig};

const RED: [u8; 3] = [255, 0, 0];
const BLUE: [u8; 3] = [0, 0, 255];

fn styled(style_attrs: &str, rules: &str) -> Vec<u8> {
    format!(
        "<html><head><title>Styles</title>\
         <style{style_attrs}>{rules}</style></head>\
         <body><p>Styled</p></body></html>"
    )
    .into_bytes()
}

fn red_rules() -> &'static str {
    "body { background-color: #ff0000; }"
}

/// `(status, extra headers, body)` for a path.
fn respond(path: &str) -> (&'static str, &'static str, Vec<u8>) {
    let ok = "200 OK";
    let html = "content-type: text/html\r\n";
    match path {
        "/basic" => (ok, html, styled("", red_rules())),
        "/order" => (
            ok,
            html,
            b"<html><head><title>Styles</title>\
              <style>body { background-color: #0000ff; }</style>\
              <style>body { background-color: #ff0000; }</style></head>\
              <body><p>Styled</p></body></html>"
                .to_vec(),
        ),
        "/media-screen" => (ok, html, styled(" media=\"screen\"", red_rules())),
        "/media-print" => (ok, html, styled(" media=\"print\"", red_rules())),
        "/media-at-rule" => (
            ok,
            html,
            styled("", "@media screen { body { background-color: #ff0000; } }"),
        ),
        "/csp-none" => (
            ok,
            "content-type: text/html\r\ncontent-security-policy: style-src 'none'\r\n",
            styled("", red_rules()),
        ),
        "/csp-nonce" => (
            ok,
            "content-type: text/html\r\ncontent-security-policy: style-src 'nonce-xyz'\r\n",
            styled(" nonce=\"xyz\"", red_rules()),
        ),
        "/csp-nonce-missing" => (
            ok,
            "content-type: text/html\r\ncontent-security-policy: style-src 'nonce-xyz'\r\n",
            styled("", red_rules()),
        ),
        "/mixed-validity" => (
            ok,
            html,
            b"<html><head><title>Styles</title>\
              <style>@font-face { font-family: X; src: url(x.woff2); } \
              body { background-color: #ff0000; } \
              @keyframes fade { 0% { opacity: 0; } 100% { opacity: 1; } }</style></head>\
              <body><p>Styled</p></body></html>"
                .to_vec(),
        ),
        "/media-list" => (ok, html, styled(" media=\"print, screen\"", red_rules())),
        "/type-plain" => (ok, html, styled(" type=\"text/plain\"", red_rules())),
        "/meta-csp-none" => (
            ok,
            html,
            b"<html><head><title>Styles</title>\
              <meta http-equiv=\"Content-Security-Policy\" content=\"style-src 'none'\">\
              <style>body { background-color: #ff0000; }</style></head>\
              <body><p>Styled</p></body></html>"
                .to_vec(),
        ),
        "/script-added" => (
            ok,
            html,
            b"<html><head><title>Styles</title></head><body><p>Styled</p>\
              <script>var s = document.createElement('style');\
              s.textContent = 'body { background-color: #ff0000; }';\
              document.body.appendChild(s);</script></body></html>"
                .to_vec(),
        ),
        "/script-changed" => (
            ok,
            html,
            b"<html><head><title>Styles</title><style id=\"s\"></style></head>\
              <body><p>Styled</p>\
              <script>document.getElementById('s').textContent = \
              'body { background-color: #ff0000; }';</script></body></html>"
                .to_vec(),
        ),
        _ => ("404 Not Found", "", Vec::new()),
    }
}

fn start_server() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
            let mut received = Vec::new();
            let mut buf = [0u8; 4096];
            while !received.windows(4).any(|w| w == b"\r\n\r\n") {
                match stream.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => received.extend_from_slice(&buf[..n]),
                }
            }
            let request = String::from_utf8_lossy(&received).into_owned();
            let (status, headers, body) = respond(request.split_whitespace().nth(1).unwrap_or("/"));
            let head = format!(
                "HTTP/1.1 {status}\r\n{headers}content-length: {}\r\nconnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(&body);
        }
    });
    port
}

fn url(port: u16, path: &str) -> String {
    format!("http://127.0.0.1:{port}{path}")
}

fn shell() -> ShellApp {
    ShellApp::new(
        WindowConfig {
            ephemeral: true,
            ..WindowConfig::default()
        },
        fixture_by_name("alpha").expect("alpha fixture"),
    )
    .expect("shell app")
}

fn settle(app: &mut ShellApp) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while app.navigation_in_flight() {
        let _ = app.poll_renderer();
        assert!(Instant::now() < deadline, "navigation did not settle");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn open(app: &mut ShellApp, port: u16, path: &str) {
    app.navigate_to(&url(port, path)).expect("navigate");
    settle(app);
    assert_eq!(app.navigation_error(), None, "{path}");
}

fn has_colour(app: &ShellApp, rgb: [u8; 3]) -> bool {
    app.frame()
        .pixels()
        .iter()
        .any(|px| px[0] == rgb[0] && px[1] == rgb[1] && px[2] == rgb[2])
}

#[test]
fn style_rules_apply_in_order_and_unevaluable_media_does_not() {
    let port = start_server();
    let mut app = shell();

    open(&mut app, port, "/basic");
    assert!(has_colour(&app, RED), "a plain <style> block applies");

    open(&mut app, port, "/order");
    assert!(has_colour(&app, RED), "the later block wins");
    assert!(!has_colour(&app, BLUE), "the earlier block is overridden");

    open(&mut app, port, "/media-screen");
    assert!(has_colour(&app, RED), "media=screen applies");

    open(&mut app, port, "/media-print");
    assert!(!has_colour(&app, RED), "media=print does not apply");

    open(&mut app, port, "/media-at-rule");
    assert!(!has_colour(&app, RED), "@media contents do not apply yet");

    open(&mut app, port, "/media-list");
    assert!(has_colour(&app, RED), "a media list with screen applies");

    open(&mut app, port, "/type-plain");
    assert!(!has_colour(&app, RED), "a non-CSS type does not apply");
}

#[test]
fn supported_rules_survive_unsupported_neighbours() {
    let port = start_server();
    let mut app = shell();

    // `@font-face` and `@keyframes` percentage selectors are
    // constructs the CSS parser rejects; the supported body
    // rule between them must still paint (review round 2).
    open(&mut app, port, "/mixed-validity");
    assert!(has_colour(&app, RED), "the supported rule applies");
}

#[test]
fn the_document_csp_decides_whether_a_style_block_applies() {
    let port = start_server();
    let mut app = shell();

    open(&mut app, port, "/csp-none");
    assert!(!has_colour(&app, RED), "style-src 'none' blocks the block");

    open(&mut app, port, "/csp-nonce");
    assert!(has_colour(&app, RED), "a matching nonce allows the block");

    open(&mut app, port, "/csp-nonce-missing");
    assert!(
        !has_colour(&app, RED),
        "a nonce policy blocks a nonceless block"
    );

    open(&mut app, port, "/meta-csp-none");
    assert!(!has_colour(&app, RED), "a meta CSP policy blocks the block");
}

#[test]
fn styles_added_or_changed_by_script_count() {
    let port = start_server();
    let mut app = shell();

    open(&mut app, port, "/script-added");
    assert!(has_colour(&app, RED), "a script-created <style> applies");

    open(&mut app, port, "/script-changed");
    assert!(has_colour(&app, RED), "a script-changed <style> applies");
}
