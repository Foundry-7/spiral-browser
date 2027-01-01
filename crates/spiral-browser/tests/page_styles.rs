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

use spiral_browser::{fetch_and_render, fixture_by_name, ShellApp, WindowConfig};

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

fn styled_attr(body_attrs: &str) -> Vec<u8> {
    format!(
        "<html><head><title>Styles</title></head>\
         <body style=\"background-color: #ff0000\" {body_attrs}><p>Styled</p></body></html>"
    )
    .into_bytes()
}

/// `(status, extra headers, body)` for a path.
fn respond(path: &str) -> (&'static str, &'static str, Vec<u8>) {
    let ok = "200 OK";
    let html = "content-type: text/html\r\n";
    let csp = |policy: &'static str| {
        Box::leak(
            format!("content-type: text/html\r\ncontent-security-policy: {policy}\r\n")
                .into_boxed_str(),
        )
    };
    match path {
        "/basic" => (ok, html, styled("", red_rules())),
        "/linked" => (
            ok,
            html,
            b"<html><head><title>Styles</title>\
              <link rel=\"stylesheet\" href=\"/red.css\"></head>\
              <body><p>Styled</p></body></html>"
                .to_vec(),
        ),
        "/red.css" => (
            ok,
            "content-type: text/css\r\n",
            red_rules().as_bytes().to_vec(),
        ),
        "/attr-basic" => (ok, html, styled_attr("")),
        "/attr-csp-none" => (ok, csp("style-src 'none'"), styled_attr("")),
        "/attr-csp-attr-none" => (
            ok,
            csp("style-src 'unsafe-inline'; style-src-attr 'none'"),
            styled_attr(""),
        ),
        "/attr-csp-attr-inline" => (
            ok,
            csp("style-src 'none'; style-src-attr 'unsafe-inline'"),
            styled_attr(""),
        ),
        "/attr-csp-default-none" => (ok, csp("default-src 'none'"), styled_attr("")),
        "/attr-csp-nonce" => (ok, csp("style-src 'nonce-xyz'"), styled_attr("")),
        "/start" => ("302 Found", "location: /dir/page\r\n", Vec::new()),
        "/dir/page" => (
            ok,
            html,
            b"<html><head><title>Styles</title>\
              <link rel=\"stylesheet\" href=\"s.css\"></head>\
              <body><p>Styled</p></body></html>"
                .to_vec(),
        ),
        "/dir/s.css" => (
            ok,
            "content-type: text/css\r\n",
            red_rules().as_bytes().to_vec(),
        ),
        "/s.css" => (
            ok,
            "content-type: text/css\r\n",
            b"body { background-color: #0000ff; }".to_vec(),
        ),
        "/attr-meta-csp-none" => (
            ok,
            html,
            b"<html><head><title>Styles</title>\
              <meta http-equiv=\"Content-Security-Policy\" content=\"style-src-attr 'none'\">\
              </head><body style=\"background-color: #ff0000\"><p>Styled</p></body></html>"
                .to_vec(),
        ),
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

fn png_has_colour(png: &[u8], rgb: [u8; 3]) -> bool {
    let decoded = spiral_imagedecoder::ImageDecoder::new()
        .decode(png)
        .expect("PNG decodes");
    decoded
        .data
        .as_chunks::<4>()
        .0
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

#[test]
fn style_attributes_are_gated_by_the_document_csp() {
    let port = start_server();
    let mut app = shell();

    open(&mut app, port, "/attr-basic");
    assert!(
        has_colour(&app, RED),
        "a style attribute applies with no CSP"
    );

    open(&mut app, port, "/attr-csp-none");
    assert!(
        !has_colour(&app, RED),
        "style-src 'none' blocks style attributes through the fallback chain"
    );

    open(&mut app, port, "/attr-csp-attr-none");
    assert!(
        !has_colour(&app, RED),
        "style-src-attr 'none' overrides style-src 'unsafe-inline'"
    );

    open(&mut app, port, "/attr-csp-attr-inline");
    assert!(
        has_colour(&app, RED),
        "style-src-attr 'unsafe-inline' overrides style-src 'none'"
    );

    open(&mut app, port, "/attr-csp-default-none");
    assert!(
        !has_colour(&app, RED),
        "default-src 'none' blocks style attributes"
    );

    open(&mut app, port, "/attr-csp-nonce");
    assert!(
        !has_colour(&app, RED),
        "a nonce-only style-src does not allow style attributes"
    );

    open(&mut app, port, "/attr-meta-csp-none");
    assert!(
        !has_colour(&app, RED),
        "a meta style-src-attr policy blocks the attribute"
    );
}

#[tokio::test]
async fn the_png_slice_applies_page_styles_and_respects_csp() {
    let port = start_server();

    let basic = fetch_and_render(&url(port, "/basic"))
        .await
        .expect("slice renders /basic");
    assert!(
        png_has_colour(&basic.png, RED),
        "the slice applies a page <style> block"
    );

    let linked = fetch_and_render(&url(port, "/linked"))
        .await
        .expect("slice renders /linked");
    assert!(
        png_has_colour(&linked.png, RED),
        "the slice loads and applies a linked stylesheet"
    );

    let blocked = fetch_and_render(&url(port, "/csp-none"))
        .await
        .expect("slice renders /csp-none");
    assert!(
        !png_has_colour(&blocked.png, RED),
        "the slice applies the document CSP to <style> blocks"
    );

    let attr = fetch_and_render(&url(port, "/attr-basic"))
        .await
        .expect("slice renders /attr-basic");
    assert!(
        png_has_colour(&attr.png, RED),
        "the slice applies style attributes with no CSP"
    );

    let attr_blocked = fetch_and_render(&url(port, "/attr-csp-none"))
        .await
        .expect("slice renders /attr-csp-none");
    assert!(
        !png_has_colour(&attr_blocked.png, RED),
        "the slice applies the CSP to style attributes"
    );

    let attr_allowed = fetch_and_render(&url(port, "/attr-csp-attr-inline"))
        .await
        .expect("slice renders /attr-csp-attr-inline");
    assert!(
        png_has_colour(&attr_allowed.png, RED),
        "the slice honours style-src-attr 'unsafe-inline'"
    );

    let redirected = fetch_and_render(&url(port, "/start"))
        .await
        .expect("slice renders /start");
    assert!(
        png_has_colour(&redirected.png, RED),
        "a relative linked stylesheet resolves against the final redirected URL"
    );
    assert!(
        !png_has_colour(&redirected.png, BLUE),
        "the redirected page does not fetch the sheet against the pre-redirect URL"
    );
}
