//! Integration tests for find-in-page skipping hidden text
//! on the windowed renderer path (M3-42).
//!
//! Drives `ShellApp::find_text` through real renderer
//! processes against a loopback server so the retained page
//! stylesheet (linked sheets, CSP-gated `<style>`, media
//! attributes, inline styles, and UA defaults) governs which
//! text nodes are visible to find.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::time::{Duration, Instant};

use spiral_browser::{fixture_by_name, ShellApp, WindowConfig};

fn respond(path: &str) -> (&'static str, &'static str, Vec<u8>) {
    let ok = "200 OK";
    let html = "content-type: text/html\r\n";
    let css = "content-type: text/css\r\n";
    match path {
        "/hidden.css" => (ok, css, b".hidden { display: none; }".to_vec()),
        "/page-linked" => (
            ok,
            html,
            b"<html><head><title>Needle in title</title>\
              <link rel=\"stylesheet\" href=\"/hidden.css\">\
              </head><body>\
              <p class=\"hidden\">linked hidden needle</p>\
              <p>visible needle</p>\
              </body></html>"
                .to_vec(),
        ),
        "/page-print-media" => (
            ok,
            html,
            b"<html><head><title>Print Media</title>\
              <style media=\"print\">.print-hidden { display: none; }</style>\
              </head><body>\
              <p class=\"print-hidden\">print-media needle</p>\
              <p>screen needle</p>\
              </body></html>"
                .to_vec(),
        ),
        "/page-csp-blocked-style" => (
            ok,
            "content-type: text/html\r\ncontent-security-policy: style-src 'none'\r\n",
            b"<html><head><title>CSP Blocked Style</title>\
              <style>.csp-hidden { display: none; }</style>\
              </head><body>\
              <p class=\"csp-hidden\">csp-blocked needle</p>\
              <p>allowed needle</p>\
              </body></html>"
                .to_vec(),
        ),
        "/page-inline-hidden" => (
            ok,
            html,
            b"<html><head><title>Needle in title</title>\
              <style>.inline-rule-hidden { display: none; } /* needle in style */</style>\
              <script>const s = 'needle in script';</script>\
              </head><body>\
              <div style=\"display: none\"><span>needle in inline style</span></div>\
              <p class=\"inline-rule-hidden\">needle in style rule</p>\
              <template>needle in template</template>\
              <p>visible body needle</p>\
              </body></html>"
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
            let _ = stream.set_read_timeout(Some(Duration::from_secs(15)));
            let mut received = Vec::new();
            let mut buf = [0u8; 4096];
            while !received.windows(4).any(|w| w == b"\r\n\r\n") {
                match stream.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => received.extend_from_slice(&buf[..n]),
                }
            }
            let request = String::from_utf8_lossy(&received).into_owned();
            let path = request.split_whitespace().nth(1).unwrap_or("/");
            let (status, headers, body) = respond(path);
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

fn open(app: &mut ShellApp, port: u16, path: &str) {
    app.navigate_to(&format!("http://127.0.0.1:{port}{path}"))
        .expect("navigate");
    let deadline = Instant::now() + Duration::from_secs(30);
    while app.navigation_in_flight() {
        let _ = app.poll_renderer();
        assert!(Instant::now() < deadline, "navigation did not settle");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(app.navigation_error(), None, "{path}");
}

#[test]
fn windowed_find_uses_retained_stylesheet_for_hidden_text() {
    let port = start_server();
    let mut app = shell();

    // (a) Linked stylesheet with `.hidden { display: none }` hides
    // the matching element from find on the windowed path.
    open(&mut app, port, "/page-linked");
    assert_eq!(app.find_text("linked hidden needle"), (0, 0));
    assert_eq!(app.find_text("needle"), (1, 1));

    // (b) `media="print"` style block and CSP-blocked `<style>` do
    // not apply on screen, so their text stays visible to find.
    open(&mut app, port, "/page-print-media");
    assert_eq!(app.find_text("print-media needle"), (1, 1));
    assert_eq!(app.find_text("needle"), (1, 2));

    open(&mut app, port, "/page-csp-blocked-style");
    assert_eq!(app.find_text("csp-blocked needle"), (1, 1));
    assert_eq!(app.find_text("needle"), (1, 2));

    // (c) Inline `style="display: none"`, `<style>` rules, and UA
    // hidden elements (`title`, `style`, `script`, `template`)
    // remain skipped on the windowed path.
    open(&mut app, port, "/page-inline-hidden");
    assert_eq!(app.find_text("needle"), (1, 1));
}
