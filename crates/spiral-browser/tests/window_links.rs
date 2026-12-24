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
    dead_port: u16,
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
        "/tall-home" => (
            ok,
            html,
            html_page(&bands(30)),
        ),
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
        "/pool-start" => (
            "302 Found",
            format!("{html}location: http://localhost:{port}/pool-mid\r\n"),
            Vec::new(),
        ),
        "/pool-mid" => (
            "302 Found",
            format!("{html}location: http://127.0.0.1:{port}/pool-final\r\n"),
            Vec::new(),
        ),
        "/pool-final" => (
            ok,
            html,
            html_page(&format!(
                "<a href=\"http://localhost:{port}/target-echo\" \
                 style=\"display:block;height:60px;background-color:#00aa00\">go-echo</a>"
            )),
        ),
        "/redir-click" => (
            "302 Found",
            format!("{html}location: /target\r\n"),
            Vec::new(),
        ),
        "/home-redir" => (
            ok,
            html,
            html_page(
                "<a href=\"/redir-click\" style=\"display:block;height:60px;\
                 background-color:#00aa00\">go-redir</a>",
            ),
        ),
        "/home-dead" => (
            ok,
            html,
            html_page(&format!(
                "<div style=\"height:60px;background-color:#ff0000\">top-band</div>                 <a href=\"http://127.0.0.1:{dead_port}/nope\" \
                 style=\"display:block;height:60px;background-color:#00aa00\">go-dead</a>"
            )),
        ),
        "/home-dl" => (
            ok,
            html,
            html_page(
                "<a href=\"/dl-file\" style=\"display:block;height:60px;\
                 background-color:#00aa00\">go-file</a>",
            ),
        ),
        "/dl-file" => (
            ok,
            "content-type: application/octet-stream\r\n\
             content-disposition: attachment; filename=\"report.bin\"\r\n"
                .to_string(),
            b"file-bytes".to_vec(),
        ),
        "/pool-bounce" => (
            "302 Found",
            // Connection: close forces a fresh dial on the
            // next visit; the evil hop stays pooled.
            format!("{html}connection: close\r\nlocation: http://localhost:{port}/pool-page\r\n"),
            Vec::new(),
        ),
        "/pool-page" => (
            ok,
            html,
            html_page(&format!(
                "<a href=\"http://127.0.0.1:{port}/target-echo\" \
                 style=\"display:block;height:60px;background-color:#00aa00\">go-echo</a>"
            )),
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
    // A port nothing listens on (bound then dropped), for
    // the failed-navigation link test.
    let dead_port = {
        let probe = TcpListener::bind("127.0.0.1:0").expect("bind dead");
        probe.local_addr().expect("addr").port()
    };
    let hits = Arc::new(Hits::default());
    let thread_hits = Arc::clone(&hits);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let hits = Arc::clone(&thread_hits);
            std::thread::spawn(move || {
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                // Keep-alive: sequential requests per connection,
                // so pooled-connection redirect hops dial nothing.
                let mut leftover: Vec<u8> = Vec::new();
                let mut buf = [0u8; 4096];
                loop {
                    while !leftover.windows(4).any(|w| w == b"\r\n\r\n") {
                        match stream.read(&mut buf) {
                            Ok(0) | Err(_) => return,
                            Ok(n) => leftover.extend_from_slice(&buf[..n]),
                        }
                    }
                    let Some(end) = leftover.windows(4).position(|w| w == b"\r\n\r\n") else {
                        return;
                    };
                    let request_bytes: Vec<u8> = leftover.drain(..end + 4).collect();
                    let request = String::from_utf8_lossy(&request_bytes).into_owned();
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
                    let (status, headers, body) = respond(&path, &cookie, port, dead_port, &hits);
                    let head = format!(
                        "HTTP/1.1 {status}\r\n{headers}content-length: {}\r\n\r\n",
                        body.len()
                    );
                    if stream.write_all(head.as_bytes()).is_err()
                        || stream.write_all(&body).is_err()
                    {
                        return;
                    }
                    if request.to_ascii_lowercase().contains("connection: close") {
                        return;
                    }
                }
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
    // Round 4 regression: a hovered-then-clicked refused
    // link must not become the reload target.
    for point in [FILE_LINK_POINT, ABOUT_LINK_POINT] {
        app.hover_at(point.0, point.1);
        app.click_at(point.0, point.1);
        settle_nav(&mut app);
        app.reload().expect("reload");
        settle_nav(&mut app);
        assert_eq!(app.navigation_error(), None, "{point:?} after reload");
        assert_eq!(
            app.current_url(),
            url(port, "/home"),
            "{point:?} after reload"
        );
        assert_eq!(app.find_text("go-target").1, 1);
    }
}

#[test]
fn back_and_forward_restore_pages_and_scroll() {
    let (port, _) = start_server();
    let mut app = shell();
    open(&mut app, &url(port, "/cookie-login"));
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
    // The forward entry repeats its original initiator
    // (the /home page): the Strict cookie set at login
    // rides along again.
    assert_eq!(app.find_text("strict_home=1").1, 1);
    assert!(!app.can_go_forward());
}

#[test]
fn reload_refetches_the_page() {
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
fn redirect_document_link_fails_closed_on_strict_cookies() {
    // Round 2 regression: the typed navigation targets
    // 127.0.0.1 but redirects to localhost. The chain
    // left the target's site, so the browser cannot
    // establish the shown document's origin from dial
    // records alone (a later pooled hop could be
    // invisible): the click initiator fails closed
    // cross-site and Strict is withheld.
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
    assert_eq!(app.find_text("cookie: missing").1, 1);
    assert_eq!(app.find_text("loc=1").1, 0);
}

#[test]
fn clicked_redirect_shows_the_final_url() {
    let (port, _) = start_server();
    let mut app = shell();
    open(&mut app, &url(port, "/home-redir"));
    app.click_at(20.0, 30.0);
    settle_nav(&mut app);
    assert_eq!(app.navigation_error(), None);
    assert_eq!(app.find_text("arrived-target").1, 1);
    assert_eq!(
        app.current_url(),
        url(port, "/target"),
        "address bar shows the final URL after a clicked redirect"
    );
}

#[test]
fn pooled_redirect_chain_fails_closed_on_strict_cookies() {
    let (port, _) = start_server();
    let mut app = shell();
    open(&mut app, &format!("http://localhost:{port}/loc-login"));
    // 127 -> localhost -> 127 (pooled hop dials nothing):
    // the chain left the typed target's site, so the
    // document origin is not established and the click's
    // initiator fails closed cross-site.
    open(&mut app, &url(port, "/pool-start"));
    assert_eq!(app.current_url(), url(port, "/pool-final"));
    app.click_at(20.0, 30.0);
    settle_nav(&mut app);
    assert_eq!(app.navigation_error(), None);
    assert_eq!(app.find_text("cookie: missing").1, 1);
    assert_eq!(app.find_text("loc=1").1, 0);
}

#[test]
fn failed_link_click_names_and_retries_the_clicked_url() {
    let (port, _) = start_server();
    let mut app = shell();
    open(&mut app, &url(port, "/home-dead"));
    app.hover_at(LINK_POINT.0, LINK_POINT.1);
    // Let the hover exchange record the clicked URL.
    wait_until(&mut app, |app| app.status_line().contains("/nope"));
    app.click_at(LINK_POINT.0, LINK_POINT.1);
    settle_nav(&mut app);
    let err = app.navigation_error().expect("dead link failed");
    assert!(
        err.contains("/nope") || err.contains("127.0.0.1"),
        "failure names the clicked target: {err}"
    );
    // Reload retries the clicked URL, not the page we were on.
    app.reload().expect("reload");
    settle_nav(&mut app);
    assert!(
        app.navigation_error().is_some(),
        "retry still targets the dead link"
    );
}

#[test]
fn download_link_click_offers_the_file() {
    let (port, _) = start_server();
    let dir = std::env::temp_dir().join(format!("spiral-window-links-dl-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("downloads dir");
    let mut app = ShellApp::new(
        WindowConfig {
            ephemeral: true,
            downloads_dir: Some(dir.clone()),
            ..WindowConfig::default()
        },
        fixture_by_name("alpha").expect("alpha fixture"),
    )
    .expect("shell app");
    open(&mut app, &url(port, "/home-dl"));
    app.click_at(20.0, 30.0);
    settle_nav(&mut app);
    let record = app.download_current().expect("download saves the file");
    assert_eq!(
        std::fs::read(&record.dest).expect("saved file"),
        b"file-bytes",
        "the clicked file (not the linking page) was offered"
    );
}

#[test]
fn double_back_while_loading_does_not_corrupt_history() {
    let (port, _) = start_server();
    let mut app = shell();
    open(&mut app, &url(port, "/home"));
    open(&mut app, &url(port, "/target"));
    assert!(app.go_back());
    assert!(!app.go_back(), "second back refused while loading");
    settle_nav(&mut app);
    assert_eq!(app.current_url(), url(port, "/home"));
    assert!(app.go_forward());
    settle_nav(&mut app);
    assert_eq!(app.current_url(), url(port, "/target"));
}

#[test]
fn pooled_bounce_second_visit_still_fails_closed() {
    // Round 3 regression: /pool-bounce (127) redirects to
    // localhost; the localhost connection stays pooled.
    // A second visit re-dials 127 (Connection: close) but
    // the hop back to localhost dials nothing — dial
    // records alone would call the initiator 127.0.0.1
    // and send its Strict cookie. The presented-frame
    // check downgrades it: withheld.
    let (port, _) = start_server();
    let mut app = shell();
    open(&mut app, &url(port, "/cookie-login"));
    open(&mut app, &url(port, "/pool-bounce"));
    assert_eq!(
        app.current_url(),
        format!("http://localhost:{port}/pool-page")
    );
    open(&mut app, &url(port, "/pool-bounce"));
    assert_eq!(
        app.current_url(),
        format!("http://localhost:{port}/pool-page")
    );
    app.click_at(20.0, 30.0);
    settle_nav(&mut app);
    assert_eq!(app.navigation_error(), None);
    assert_eq!(app.find_text("cookie: missing").1, 1);
    assert_eq!(app.find_text("strict_home=1").1, 0);
}

#[test]
fn trusted_history_traversal_does_not_duplicate_entries() {
    // Round 4 regression: back/forward/reload involving
    // trusted (fixture) pages commit in place instead of
    // pushing duplicates that corrupt the stack.
    let (port, _) = start_server();
    let mut app = shell();
    assert!(!app.can_go_back(), "initial fixture is the first entry");
    app.reload().expect("reload fixture");
    assert!(
        !app.can_go_back(),
        "reload must not duplicate the fixture entry"
    );

    open(&mut app, &url(port, "/target"));
    assert!(app.can_go_back());

    assert!(app.go_back());
    settle_nav(&mut app);
    assert_eq!(app.current_url(), "spiral-fixture://alpha/");
    assert!(!app.can_go_back(), "back landed on the first entry");
    assert!(app.can_go_forward());

    app.reload().expect("reload fixture after back");
    assert!(!app.can_go_back(), "fixture reload duplicated an entry");
    assert!(
        app.can_go_forward(),
        "fixture reload dropped the forward entry"
    );

    assert!(app.go_forward());
    settle_nav(&mut app);
    assert_eq!(app.current_url(), url(port, "/target"));
    assert!(app.can_go_back());
    assert!(!app.can_go_forward());
}

#[test]
fn opening_about_blank_preserves_the_leaving_pages_scroll() {
    // Round 4 regression: saving the leaving page's scroll
    // must happen before the trusted load resets the
    // displayed offset, or Back lands at the top.
    let (port, _) = start_server();
    let mut app = shell();
    open(&mut app, &url(port, "/tall-home"));
    app.scroll_to(600.0);
    wait_until(&mut app, |app| (app.scroll_offset() - 600.0).abs() < 1.0);
    open(&mut app, "about:blank");
    assert!(app.go_back());
    settle_nav(&mut app);
    wait_until(&mut app, |app| (app.scroll_offset() - 600.0).abs() < 1.0);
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
    // Composite the surface-drawn status strip onto the
    // headless frame so the evidence shows it (round 4).
    let (strip, strip_w, strip_h) = app.status_strip_pixels().expect("status strip");
    let frame = app.frame();
    let (fw, fh) = (frame.width() as usize, frame.height() as usize);
    let mut pixels = frame.pixels().to_vec();
    let y0 = fh - strip_h as usize;
    for row in 0..strip_h as usize {
        for x in 0..(strip_w as usize).min(fw) {
            pixels[(y0 + row) * fw + x] = strip[row * strip_w as usize + x];
        }
    }
    let composited =
        spiral_render::SoftwareRenderer::from_pixels(frame.width(), frame.height(), pixels)
            .expect("composite frame");
    let png = spiral_render::encode_png(&composited).expect("PNG encodes");
    std::fs::write(&out, png).expect("screenshot written");
    assert_eq!(pixel_at(&app, 2, 2), [255, 0, 0, 255]);
    assert_eq!(composited.pixels()[(fh - 2) * fw + 2], [238, 238, 238, 255]);
}
