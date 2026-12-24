//! Integration test: clicking links, hover status, and
//! back/forward/reload in the window (M3-54).
//!
//! Drives the shell through real renderer processes
//! against loopback servers. Link bands are block-sized
//! so viewport-logical click coordinates are exact.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use spiral_browser::{fixture_by_name, ShellApp, WindowConfig};

fn html_page(body: &str) -> Vec<u8> {
    format!("<html><head><title>t</title></head><body>{body}</body></html>").into_bytes()
}

fn bands(count: usize) -> String {
    let mut body = String::new();
    for i in 0..count {
        body.push_str(&format!(
            "<div style=\"height:60px;background-color:#336699\">band-{i}</div>"
        ));
    }
    body
}

#[derive(Default)]
struct Hits {
    counted: AtomicUsize,
}

fn respond(
    path: &str,
    cookie_header: &str,
    port: u16,
    hits: &Hits,
) -> (&'static str, String, Vec<u8>) {
    let ok = "200 OK";
    let html = "content-type: text/html\r\n".to_string();
    let echo = if cookie_header.is_empty() {
        "missing".to_string()
    } else {
        cookie_header.to_string()
    };
    match path {
        "/home" => (
            ok,
            html,
            html_page(&format!(
                "<div style=\"height:60px;background-color:#ff0000\">top-band</div>\
                 <a href=\"/target\" style=\"display:block;height:60px;\
                 background-color:#00aa00\">go-target</a>\
                 <a href=\"javascript:void(0)\" style=\"display:block;height:60px;\
                 background-color:#0000ff\">js-link</a>\
                 <a href=\"file:///etc/passwd\" style=\"display:block;height:60px;\
                 background-color:#333333\">file-link</a>\
                 <a href=\"about:blank\" style=\"display:block;height:60px;\
                 background-color:#666666\">about-link</a>{}",
                bands(30)
            )),
        ),
        "/cookie-login" => (
            ok,
            format!("{html}set-cookie: strict_home=1; Path=/; SameSite=Strict\r\n"),
            html_page("<p>cookie set</p>"),
        ),
        "/loc-login" => (
            ok,
            format!("{html}set-cookie: loc=1; Domain=localhost; Path=/; SameSite=Strict\r\n"),
            html_page("<p>loc set</p>"),
        ),
        "/home-xsite" => (
            ok,
            html,
            html_page(&format!(
                "<a href=\"http://localhost:{port}/target-echo\" \
                 style=\"display:block;height:60px;background-color:#00aa00\">\
                 go-xsite</a>{}",
                bands(5)
            )),
        ),
        "/target" => (
            ok,
            html,
            html_page(&format!(
                "<p>arrived-target</p><p>cookie: {echo}</p>{}",
                bands(30)
            )),
        ),
        "/redir-to-loc" => (
            "302 Found",
            format!("{html}location: http://localhost:{port}/redir-landed\r\n"),
            Vec::new(),
        ),
        "/redir-landed" => (
            ok,
            html,
            html_page(
                "<a href=\"/target-echo\" style=\"display:block;height:60px;\
                 background-color:#00aa00\">go-echo</a>",
            ),
        ),
        "/target-echo" => (ok, html, html_page(&format!("<p>cookie: {echo}</p>"))),
        "/counted" => {
            let n = hits.counted.fetch_add(1, Ordering::SeqCst) + 1;
            (ok, html, html_page(&format!("<p>hit-{n}</p>")))
        }
        _ => ("404 Not Found", String::new(), Vec::new()),
    }
}

fn start_server() -> (u16, Arc<Hits>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let hits = Arc::new(Hits::default());
    let thread_hits = Arc::clone(&hits);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let hits = Arc::clone(&thread_hits);
            std::thread::spawn(move || {
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                let mut received = Vec::new();
                let mut buf = [0u8; 4096];
                while !received.windows(4).any(|w| w == b"\r\n\r\n") {
                    match stream.read(&mut buf) {
                        Ok(0) | Err(_) => return,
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
                    .unwrap_or("/")
                    .to_string();
                let cookie = request
                    .lines()
                    .find(|line| line.to_ascii_lowercase().starts_with("cookie:"))
                    .map(|line| line[("cookie:").len()..].trim().to_string())
                    .unwrap_or_default();
                let (status, headers, body) = respond(&path, &cookie, port, &hits);
                let head = format!(
                    "HTTP/1.1 {status}\r\n{headers}content-length: {}\r\nconnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(&body);
            });
        }
    });
    (port, hits)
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

fn settle_nav(app: &mut ShellApp) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while app.navigation_in_flight() {
        let _ = app.poll_renderer();
        assert!(Instant::now() < deadline, "navigation did not settle");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn open(app: &mut ShellApp, url: &str) {
    app.navigate_to(url).expect("navigate");
    settle_nav(app);
    assert_eq!(app.navigation_error(), None, "{url}");
}

fn wait_until(app: &mut ShellApp, ready: impl Fn(&ShellApp) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let _ = app.poll_renderer();
        if ready(app) {
            return;
        }
        assert!(Instant::now() < deadline, "condition never became true");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn pixel_at(app: &ShellApp, x: usize, y: usize) -> [u8; 4] {
    let frame = app.frame();
    frame.pixels()[y * frame.width() as usize + x]
}

/// The /home link band: first band (60px, red) then the
/// green link band below it; body margin shifts both by
/// a few px, so click/hover mid-band at y=90.
const LINK_POINT: (f32, f32) = (20.0, 90.0);
const JS_LINK_POINT: (f32, f32) = (20.0, 150.0);
const FILE_LINK_POINT: (f32, f32) = (20.0, 210.0);
const ABOUT_LINK_POINT: (f32, f32) = (20.0, 270.0);

#[test]
fn clicking_a_link_navigates_and_hover_shows_the_target() {
    let (port, _) = start_server();
    let mut app = shell();
    open(&mut app, &url(port, "/home"));
    assert_eq!(app.find_text("go-target").1, 1);

    app.hover_at(LINK_POINT.0, LINK_POINT.1);
    let target = url(port, "/target");
    wait_until(&mut app, |app| app.status_line() == target);

    app.click_at(LINK_POINT.0, LINK_POINT.1);
    settle_nav(&mut app);
    assert_eq!(app.navigation_error(), None);
    assert_eq!(app.find_text("arrived-target").1, 1);
    assert_eq!(app.current_url(), target);
}

#[test]
fn javascript_file_and_about_links_do_nothing() {
    let (port, _) = start_server();
    let mut app = shell();
    open(&mut app, &url(port, "/home"));
    for point in [JS_LINK_POINT, FILE_LINK_POINT, ABOUT_LINK_POINT] {
        app.click_at(point.0, point.1);
        settle_nav(&mut app);
        assert_eq!(app.navigation_error(), None, "{point:?}");
        assert_eq!(app.current_url(), url(port, "/home"), "{point:?}");
        assert_eq!(app.find_text("go-target").1, 1);
    }
}

#[test]
fn back_and_forward_restore_pages_and_scroll() {
    let (port, _) = start_server();
    let mut app = shell();
    open(&mut app, &url(port, "/home"));
    app.scroll_to(600.0);
    wait_until(&mut app, |app| (app.scroll_offset() - 600.0).abs() < 1.0);

    open(&mut app, &url(port, "/target"));
    assert_eq!(app.scroll_offset(), 0.0);
    app.scroll_to(300.0);
    wait_until(&mut app, |app| (app.scroll_offset() - 300.0).abs() < 1.0);
    assert!(app.can_go_back());
    assert!(!app.can_go_forward());

    assert!(app.go_back());
    settle_nav(&mut app);
    wait_until(&mut app, |app| (app.scroll_offset() - 600.0).abs() < 1.0);
    assert_eq!(app.current_url(), url(port, "/home"));
    assert!(app.can_go_forward());

    assert!(app.go_forward());
    settle_nav(&mut app);
    wait_until(&mut app, |app| (app.scroll_offset() - 300.0).abs() < 1.0);
    assert_eq!(app.current_url(), url(port, "/target"));
    assert!(!app.can_go_forward());
}

#[test]
fn reload_repeats_the_navigation_and_initiator() {
    let (port, hits) = start_server();
    let mut app = shell();
    open(&mut app, &url(port, "/cookie-login"));
    open(&mut app, &url(port, "/counted"));
    assert_eq!(app.find_text("hit-1").1, 1);
    assert_eq!(hits.counted.load(Ordering::SeqCst), 1);

    app.reload().expect("reload");
    settle_nav(&mut app);
    assert_eq!(app.navigation_error(), None);
    assert_eq!(app.find_text("hit-2").1, 1);
    assert_eq!(hits.counted.load(Ordering::SeqCst), 2);
}

#[test]
fn same_site_link_click_sends_strict_cookies_cross_site_withholds() {
    let (port, _) = start_server();
    let mut app = shell();
    open(&mut app, &url(port, "/cookie-login"));
    open(&mut app, &url(port, "/home"));
    // Same-site link click: the /home page started this
    // navigation, so its Strict cookie rides along.
    app.click_at(LINK_POINT.0, LINK_POINT.1);
    settle_nav(&mut app);
    assert_eq!(app.navigation_error(), None);
    assert_eq!(app.find_text("strict_home=1").1, 1);
    open(&mut app, &format!("http://localhost:{port}/loc-login"));
    open(&mut app, &url(port, "/home-xsite"));
    // The xsite link band is the first band on its page.
    app.click_at(20.0, 30.0);
    settle_nav(&mut app);
    assert_eq!(app.navigation_error(), None);
    // Cross-site initiator (127.0.0.1 page): Strict withheld.
    assert_eq!(app.find_text("cookie: missing").1, 1);
    // Reload repeats the original initiator: still withheld.
    app.reload().expect("reload");
    settle_nav(&mut app);
    assert_eq!(app.navigation_error(), None);
    assert_eq!(app.find_text("cookie: missing").1, 1);
    assert_eq!(app.find_text("loc=1").1, 0);
}

#[test]
fn redirect_document_link_uses_its_own_site_as_initiator() {
    // Round 2 regression: the typed navigation targets
    // 127.0.0.1 but redirects to localhost; the localhost
    // page's same-site link must send its Strict cookie
    // (initiator = site actually shown, from broker dial
    // records — not the originally requested URL).
    let (port, _) = start_server();
    let mut app = shell();
    open(&mut app, &format!("http://localhost:{port}/loc-login"));
    open(&mut app, &url(port, "/redir-to-loc"));
    assert_eq!(
        app.current_url(),
        format!("http://localhost:{port}/redir-landed")
    );
    app.click_at(20.0, 30.0);
    settle_nav(&mut app);
    assert_eq!(app.navigation_error(), None);
    assert_eq!(app.find_text("loc=1").1, 1);
}

#[test]
fn trusted_fixture_surface_scrolls_and_resizes() {
    let mut app = shell();
    // The alpha fixture presents at the default viewport;
    // shrink the viewport so its page is taller than it.
    app.resize_to(1024.0, 20.0, 1.0);
    assert_eq!(app.frame().height(), 20);
    assert!(
        app.page_height() > 20.0,
        "fixture page height {}",
        app.page_height()
    );
    app.scroll_to(10.0);
    assert!(
        app.scroll_offset() > 0.0,
        "fixture scrolled to {}",
        app.scroll_offset()
    );
}

/// Rendered-output evidence capture (as in `page_images`):
/// writes the /home frame (status strip showing the hovered
/// link) as a PNG to `$SPIRAL_SCREENSHOT_OUT`.
#[test]
#[ignore = "evidence capture only; run explicitly with SPIRAL_SCREENSHOT_OUT set"]
fn capture_link_screenshot() {
    let (port, _) = start_server();
    let mut app = shell();
    open(&mut app, &url(port, "/home"));
    app.hover_at(LINK_POINT.0, LINK_POINT.1);
    let target = url(port, "/target");
    wait_until(&mut app, |app| app.status_line() == target);
    let out = std::env::var("SPIRAL_SCREENSHOT_OUT").expect("SPIRAL_SCREENSHOT_OUT set");
    let png = spiral_render::encode_png(app.frame()).expect("PNG encodes");
    std::fs::write(&out, png).expect("screenshot written");
    assert_eq!(pixel_at(&app, 2, 2), [255, 0, 0, 255]);
}
