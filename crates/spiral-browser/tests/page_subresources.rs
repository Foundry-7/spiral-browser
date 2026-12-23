//! Integration test: external stylesheets load through the
//! shared subresource loader and apply in document order
//! (M3-51).
//!
//! Drives the shell through real renderer processes against
//! a loopback server that also records requested paths (the
//! per-page fetch count limit is part of the evidence).
//! Covered: linked sheets applying before/after `<style>`
//! blocks, `@import` to the stated depth and not past it,
//! late `@import`s ignored, and refusals — CSP, SRI
//! mismatch, wrong content type, `nosniff` without a type,
//! 404 — plus the count and time limits. Mixed content is
//! refused by the same loader path and is pinned in
//! `subresource.rs` unit tests (an https document cannot be
//! served by this plain loopback server). Pixel checks use
//! a body background, as in `page_styles.rs`.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use spiral_browser::subresource::SubresourceLimits;
use spiral_browser::{fixture_by_name, ShellApp, WindowConfig};

const RED: [u8; 3] = [255, 0, 0];
const BLUE: [u8; 3] = [0, 0, 255];
const RED_CSS: &[u8] = b"body { background-color: #ff0000; }";
const BLUE_CSS: &[u8] = b"body { background-color: #0000ff; }";
/// `sha256-` SRI token for [`RED_CSS`] (computed from the
/// bytes above; the mismatching test uses all-zero digest).
const RED_SRI: &str = "sha256-/FFH5m/K+n6LETMblWj2ECrcXshXfJAYZZ4ihfWeSbg=";
const BAD_SRI: &str = "sha256-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";

fn css_page(head: &str) -> Vec<u8> {
    format!(
        "<html><head><title>Subresources</title>{head}</head>\
         <body><p>Styled</p></body></html>"
    )
    .into_bytes()
}

/// `(status, extra headers, body)` for a path. `peer_port`
/// is the second loopback origin's port, for the
/// cross-origin cases.
fn respond(path: &str, peer_port: u16) -> (&'static str, String, Vec<u8>) {
    let ok = "200 OK";
    let html = "content-type: text/html\r\n".to_string();
    let css = "content-type: text/css\r\n".to_string();
    match path {
        "/basic.css" | "/red.css" | "/imported.css" | "/deep.css" | "/chain4.css" | "/slow.css"
        | "/x.css" | "/sub/deep.css" => (ok, css, RED_CSS.to_vec()),
        "/redir.css" => (
            "302 Found",
            "location: /sub/real.css\r\n".to_string(),
            Vec::new(),
        ),
        "/sub/real.css" => (ok, css, b"@import \"deep.css\";".to_vec()),
        "/blue.css" => (ok, css, BLUE_CSS.to_vec()),
        "/mid.css" => (ok, css, b"@import \"/deep.css\";".to_vec()),
        "/chain1.css" => (ok, css, b"@import \"/chain2.css\";".to_vec()),
        "/chain2.css" => (ok, css, b"@import \"/chain3.css\";".to_vec()),
        "/chain3.css" => (ok, css, b"@import \"/chain4.css\";".to_vec()),
        "/fake.css" => (
            ok,
            "content-type: text/html\r\n".to_string(),
            RED_CSS.to_vec(),
        ),
        "/notype.css" => (
            ok,
            "x-content-type-options: nosniff\r\n".to_string(),
            RED_CSS.to_vec(),
        ),
        "/untyped.css" => (ok, String::new(), RED_CSS.to_vec()),
        "/page-basic" => (
            ok,
            html,
            css_page("<link rel=\"stylesheet\" href=\"/basic.css\">"),
        ),
        "/page-order-style-first" => (
            ok,
            html,
            css_page(
                "<style>body { background-color: #0000ff; }</style>\
                 <link rel=\"stylesheet\" href=\"/red.css\">",
            ),
        ),
        "/page-order-link-first" => (
            ok,
            html,
            css_page(
                "<link rel=\"stylesheet\" href=\"/red.css\">\
                 <style>body { background-color: #0000ff; }</style>",
            ),
        ),
        "/page-media-print" => (
            ok,
            html,
            css_page("<link rel=\"stylesheet\" media=\"print\" href=\"/red.css\">"),
        ),
        "/page-disabled" => (
            ok,
            html,
            css_page("<link rel=\"stylesheet\" disabled href=\"/red.css\">"),
        ),
        "/page-import" => (
            ok,
            html,
            css_page("<style>@import \"/imported.css\";</style>"),
        ),
        "/page-import-nested" => (ok, html, css_page("<style>@import \"/mid.css\";</style>")),
        "/page-import-depth" => (
            ok,
            html,
            css_page("<style>@import \"/chain1.css\";</style>"),
        ),
        "/page-import-late" => (
            ok,
            html,
            css_page("<style>body { color: #0000ff; } @import \"/red.css\";</style>"),
        ),
        "/page-csp-none" => (
            ok,
            "content-type: text/html\r\ncontent-security-policy: style-src 'none'\r\n".to_string(),
            css_page("<link rel=\"stylesheet\" href=\"/red.css\">"),
        ),
        "/page-sri-good" => (
            ok,
            html,
            css_page(&format!(
                "<link rel=\"stylesheet\" href=\"/red.css\" integrity=\"{RED_SRI}\">"
            )),
        ),
        "/page-sri-bad" => (
            ok,
            html,
            css_page(&format!(
                "<link rel=\"stylesheet\" href=\"/red.css\" integrity=\"{BAD_SRI}\">"
            )),
        ),
        "/page-content-type" => (
            ok,
            html,
            css_page("<link rel=\"stylesheet\" href=\"/fake.css\">"),
        ),
        "/page-nosniff-no-type" => (
            ok,
            html,
            css_page("<link rel=\"stylesheet\" href=\"/notype.css\">"),
        ),
        "/page-no-type" => (
            ok,
            html,
            css_page("<link rel=\"stylesheet\" href=\"/untyped.css\">"),
        ),
        "/page-missing-css" => (
            ok,
            html,
            css_page("<link rel=\"stylesheet\" href=\"/missing.css\">"),
        ),
        "/page-slow" => (
            ok,
            html,
            css_page("<link rel=\"stylesheet\" href=\"/slow.css\">"),
        ),
        "/commented.css" => (ok, css, b"/* licence */ @import \"/deep.css\";".to_vec()),
        "/page-import-comment" => (
            ok,
            html,
            css_page("<style>/* licence */ @import \"/red.css\";</style>"),
        ),
        "/page-import-comment-nested" => (
            ok,
            html,
            css_page("<style>@import \"/commented.css\";</style>"),
        ),
        "/page-import-redirect" => (ok, html, css_page("<style>@import \"/redir.css\";</style>")),
        "/page-cross-origin" => (
            ok,
            html,
            css_page(&format!(
                "<link rel=\"stylesheet\" href=\"http://127.0.0.1:{peer_port}/x.css\">"
            )),
        ),
        "/page-cross-csp" => (
            ok,
            "content-type: text/html\r\ncontent-security-policy: style-src 'self'\r\n".to_string(),
            css_page(&format!(
                "<link rel=\"stylesheet\" href=\"http://127.0.0.1:{peer_port}/x.css\">"
            )),
        ),
        "/page-count" => {
            let links: String = (0..40)
                .map(|i| format!("<link rel=\"stylesheet\" href=\"/count{i}.css\">"))
                .collect();
            (ok, html, css_page(&links))
        }
        _ if path.starts_with("/count") => (ok, css, RED_CSS.to_vec()),
        _ => ("404 Not Found", String::new(), Vec::new()),
    }
}

struct Server {
    port: u16,
    paths: Arc<Mutex<Vec<String>>>,
    peer: Arc<Mutex<u16>>,
}

impl Server {
    fn set_peer(&self, peer_port: u16) {
        *self.peer.lock().expect("peer lock") = peer_port;
    }
}

fn start_server() -> Server {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let paths = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&paths);
    let peer = Arc::new(Mutex::new(0u16));
    let peer_in_thread = Arc::clone(&peer);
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
            let path = request.split_whitespace().nth(1).unwrap_or("/").to_string();
            recorded.lock().expect("paths lock").push(path.clone());
            if path == "/slow.css" {
                // Ten seconds: far past the loader's stated
                // time budget, so the fetch must be abandoned
                // and the paint proceed without it.
                std::thread::sleep(Duration::from_secs(10));
            }
            let peer_port = *peer_in_thread.lock().expect("peer lock");
            let (status, headers, body) = respond(&path, peer_port);
            let head = format!(
                "HTTP/1.1 {status}\r\n{headers}content-length: {}\r\nconnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(&body);
        }
    });
    Server { port, paths, peer }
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
fn linked_stylesheets_apply_in_document_order() {
    let server = start_server();
    let mut app = shell();

    open(&mut app, server.port, "/page-basic");
    assert!(has_colour(&app, RED), "a linked stylesheet applies");

    open(&mut app, server.port, "/page-order-style-first");
    assert!(
        has_colour(&app, RED),
        "the later link wins over the style block"
    );
    assert!(!has_colour(&app, BLUE), "the earlier block is overridden");

    open(&mut app, server.port, "/page-order-link-first");
    assert!(
        has_colour(&app, BLUE),
        "the later style block wins over the link"
    );
    assert!(!has_colour(&app, RED), "the earlier link is overridden");

    open(&mut app, server.port, "/page-media-print");
    assert!(!has_colour(&app, RED), "a print link does not apply");

    open(&mut app, server.port, "/page-disabled");
    assert!(!has_colour(&app, RED), "a disabled link does not apply");
}

#[test]
fn imports_apply_to_the_stated_depth_only() {
    let server = start_server();
    let mut app = shell();

    open(&mut app, server.port, "/page-import");
    assert!(has_colour(&app, RED), "a first-level @import applies");

    open(&mut app, server.port, "/page-import-nested");
    assert!(has_colour(&app, RED), "a nested @import applies");

    open(&mut app, server.port, "/page-import-depth");
    assert!(
        !has_colour(&app, RED),
        "an import past the depth limit is skipped"
    );

    open(&mut app, server.port, "/page-import-late");
    assert!(
        !has_colour(&app, RED),
        "an @import after other rules is ignored"
    );

    // The import follows a redirect to /sub/real.css, whose
    // own relative @import must resolve against that final
    // URL (/sub/deep.css), not the redirecting one.
    open(&mut app, server.port, "/page-import-redirect");
    assert!(
        has_colour(&app, RED),
        "a redirected, relative @import applies"
    );

    // A leading licence comment must not hide the @import
    // (bot review round 1), inline or in a fetched sheet.
    open(&mut app, server.port, "/page-import-comment");
    assert!(has_colour(&app, RED), "a comment-led @import applies");

    open(&mut app, server.port, "/page-import-comment-nested");
    assert!(
        has_colour(&app, RED),
        "a comment-led nested @import applies"
    );
}

#[test]
fn cross_origin_sheets_follow_document_policy() {
    // ADR 0044 decision 3: cross-origin stylesheets are
    // allowed under the document CSP (judged per hop in the
    // client), unlike classic scripts' same-origin subset.
    let page_server = start_server();
    let sheet_server = start_server();
    page_server.set_peer(sheet_server.port);
    let mut app = shell();

    open(&mut app, page_server.port, "/page-cross-origin");
    assert!(has_colour(&app, RED), "a cross-origin sheet applies");

    open(&mut app, page_server.port, "/page-cross-csp");
    assert!(
        !has_colour(&app, RED),
        "style-src 'self' refuses the cross-origin sheet"
    );
}

#[test]
fn refused_stylesheets_do_not_apply() {
    let server = start_server();
    let mut app = shell();

    open(&mut app, server.port, "/page-sri-good");
    assert!(has_colour(&app, RED), "a matching integrity hash applies");

    open(&mut app, server.port, "/page-csp-none");
    assert!(!has_colour(&app, RED), "style-src 'none' refuses the fetch");

    open(&mut app, server.port, "/page-sri-bad");
    assert!(
        !has_colour(&app, RED),
        "a mismatching integrity hash refuses"
    );

    open(&mut app, server.port, "/page-content-type");
    assert!(!has_colour(&app, RED), "a text/html stylesheet is refused");

    open(&mut app, server.port, "/page-nosniff-no-type");
    assert!(!has_colour(&app, RED), "nosniff without a type is refused");

    open(&mut app, server.port, "/page-no-type");
    assert!(
        has_colour(&app, RED),
        "no type and no nosniff still applies"
    );

    open(&mut app, server.port, "/page-missing-css");
    assert!(
        !has_colour(&app, RED),
        "a 404 stylesheet simply does not apply"
    );
    assert_eq!(
        app.find_text("Styled").1,
        1,
        "the page itself still renders"
    );
}

#[test]
fn limits_bound_fetch_count_and_time() {
    let server = start_server();
    let mut app = shell();

    open(&mut app, server.port, "/page-count");
    assert!(has_colour(&app, RED), "the sheets within the limit apply");
    let counted = server
        .paths
        .lock()
        .expect("paths lock")
        .iter()
        .filter(|path| path.starts_with("/count"))
        .count();
    assert_eq!(
        counted,
        SubresourceLimits::default().max_fetches,
        "fetches stop at the per-page count limit"
    );

    // The slow sheet (10s server delay) must not hold the
    // paint: settle() returning at all, with the sheet
    // unapplied, is the evidence the budget cut it off.
    open(&mut app, server.port, "/page-slow");
    assert!(!has_colour(&app, RED), "the slow sheet is abandoned");
    assert_eq!(
        app.find_text("Styled").1,
        1,
        "the page itself still renders"
    );
}

/// Rendered-output evidence capture (bot review round 1):
/// writes the `/page-basic` frame (red body via a linked
/// stylesheet) as a PNG to `$SPIRAL_SCREENSHOT_OUT`, for
/// attaching to the PR. Ignored in normal runs; the pixel
/// assertions above are the regression proof.
///
/// ```sh
/// SPIRAL_SCREENSHOT_OUT=/path/page-styles-basic.png \
///   cargo test -p spiral-browser --test page_subresources \
///   capture_linked_stylesheet_screenshot -- --ignored --nocapture
/// ```
#[test]
#[ignore = "evidence capture only; run explicitly with SPIRAL_SCREENSHOT_OUT set"]
fn capture_linked_stylesheet_screenshot() {
    let server = start_server();
    let mut app = shell();
    open(&mut app, server.port, "/page-basic");
    assert!(has_colour(&app, RED), "the linked sheet applied");
    let out = std::env::var("SPIRAL_SCREENSHOT_OUT").expect("SPIRAL_SCREENSHOT_OUT set");
    let png = spiral_render::encode_png(app.frame()).expect("PNG encodes");
    std::fs::write(&out, png).expect("screenshot written");
}
