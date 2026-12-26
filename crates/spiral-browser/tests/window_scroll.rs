//! Integration test: the window scrolls pages, relayouts
//! on resize, paints at the display scale, and honours
//! `#fragment` and find scroll targets (M3-53).
//!
//! Drives the shell through real renderer processes
//! against loopback servers. Colour-banded marker blocks
//! make the visible slice assertable by pixel.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::time::{Duration, Instant};

use spiral_browser::{fixture_by_name, ShellApp, WindowConfig};

const RED: [u8; 4] = [255, 0, 0, 255];
const GREEN: [u8; 4] = [0, 170, 0, 255];
const MAGENTA: [u8; 4] = [255, 0, 255, 255];

fn html_page(body: &str) -> Vec<u8> {
    // `margin: 0` keeps the bands at exact 60px offsets
    // from the page top, independent of the UA body
    // margin (M3-41) these tests do not exercise.
    format!("<html><head><title>t</title></head><body style=\"margin:0\">{body}</body></html>")
        .into_bytes()
}

fn bands(count: usize) -> String {
    let colours = ["#ff0000", "#00aa00", "#0000ff"];
    let mut body = String::new();
    for i in 0..count {
        body.push_str(&format!(
            "<div style=\"height:60px;background-color:{}\">marker-{i}</div>",
            colours[i % 3]
        ));
    }
    body
}

fn respond(path: &str) -> Vec<u8> {
    match path {
        "/tall" => html_page(&bands(120)),
        "/fragment-page" => {
            let mut body = String::new();
            for _ in 0..20 {
                body.push_str("<div style=\"height:60px;background-color:#0000ff\"></div>");
            }
            body.push_str(
                "<div id=\"target\" style=\"height:60px;background-color:#ff00ff\">\
                 target-here</div>",
            );
            for _ in 0..20 {
                body.push_str("<div style=\"height:60px;background-color:#0000ff\"></div>");
            }
            html_page(&body)
        }
        "/find-page" => {
            let mut body = String::new();
            for _ in 0..20 {
                body.push_str("<div style=\"height:60px;background-color:#ffffff\"></div>");
            }
            body.push_str("<div style=\"height:60px\">needle-here</div>");
            html_page(&body)
        }
        "/huge" => html_page(
            "<div style=\"height:100000px;background-color:#ff0000\"></div><div>end</div>",
        ),
        _ => b"not found".to_vec(),
    }
}

fn start_server() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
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
                let body = respond(&path);
                let head = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: text/html\r\ncontent-length: {}\r\n\
                     connection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(&body);
            });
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

/// Poll view frames until `ready` holds (scroll/resize
/// repaints land asynchronously on the frame channel).
fn wait_view(app: &mut ShellApp, ready: impl Fn(&ShellApp) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let _ = app.poll_renderer();
        if ready(app) {
            return;
        }
        assert!(Instant::now() < deadline, "view repaint never landed");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn pixel_at(app: &ShellApp, x: usize, y: usize) -> [u8; 4] {
    let frame = app.frame();
    frame.pixels()[y * frame.width() as usize + x]
}

#[test]
fn scroll_moves_the_viewport_within_the_page() {
    let port = start_server();
    let mut app = shell();
    open(&mut app, &url(port, "/tall"));
    assert!(
        app.page_height() > 2000.0,
        "page height {}",
        app.page_height()
    );
    assert_eq!(pixel_at(&app, 2, 2), RED, "first band at top");

    // Ten 60px bands down: band 10 is green.
    app.scroll_to(600.0);
    wait_view(&mut app, |app| pixel_at(app, 2, 2) == GREEN);
    assert!((app.scroll_offset() - 600.0).abs() < 1.0);

    // PageDown advances one viewport, End clamps at the
    // last full page, Home returns to the top.
    let before = app.scroll_offset();
    app.page_down();
    wait_view(&mut app, |app| app.scroll_offset() > before);
    assert!((app.scroll_offset() - before - 740.0).abs() < 1.0);
    app.scroll_to(f32::MAX);
    let max_scroll = app.page_height() - 740.0;
    wait_view(&mut app, |app| {
        (app.scroll_offset() - max_scroll).abs() < 1.0
    });
    app.scroll_to(0.0);
    wait_view(&mut app, |app| pixel_at(app, 2, 2) == RED);
    assert_eq!(app.scroll_offset(), 0.0);
}

#[test]
fn resize_relays_out_and_hidpi_paints_at_device_scale() {
    let port = start_server();
    let mut app = shell();
    open(&mut app, &url(port, "/tall"));

    app.resize_to(512.0, 384.0, 1.0);
    wait_view(&mut app, |app| {
        app.frame().width() == 512 && app.frame().height() == 356
    });
    assert_eq!(app.viewport_size(), (512.0, 384.0, 1.0));

    // Same logical size at 2x: device-pixel frame doubles.
    app.resize_to(512.0, 384.0, 2.0);
    wait_view(&mut app, |app| {
        app.frame().width() == 1024 && app.frame().height() == 712
    });
    assert_eq!(app.viewport_size(), (512.0, 384.0, 2.0));
    assert_eq!(pixel_at(&app, 4, 4), RED, "content still paints at 2x");
}

#[test]
fn fragment_address_scrolls_to_its_target() {
    let port = start_server();
    let mut app = shell();
    open(&mut app, &url(port, "/fragment-page#target"));
    // The target sits after twenty 60px spacers.
    assert!(
        app.scroll_offset() > 1000.0,
        "scrolled to fragment, offset {}",
        app.scroll_offset()
    );
    assert_eq!(pixel_at(&app, 2, 2), MAGENTA, "target band at top");
}

#[test]
fn find_scrolls_its_match_into_view() {
    let port = start_server();
    let mut app = shell();
    open(&mut app, &url(port, "/find-page"));
    assert_eq!(app.scroll_offset(), 0.0);
    let (current, total) = app.find_text("needle-here");
    assert_eq!((current, total), (1, 1));
    // The match sits at y=1200 of a 1260px page: the
    // clamped scroll puts the last viewport over it.
    wait_view(&mut app, |app| {
        (app.scroll_offset() - (app.page_height() - 740.0)).abs() < 1.0
    });
    assert!(app.scroll_offset() > 400.0);
}

#[test]
fn frames_stay_bounded_however_tall_the_page() {
    let port = start_server();
    let mut app = shell();
    open(&mut app, &url(port, "/huge"));
    assert!(
        app.page_height() > 100_000.0,
        "page height {}",
        app.page_height()
    );
    assert_eq!(app.frame().width(), 1024);
    assert_eq!(
        app.frame().height(),
        740,
        "frame is the viewport, not the page"
    );
    app.scroll_to(f32::MAX);
    let max_scroll = app.page_height() - 740.0;
    wait_view(&mut app, |app| {
        (app.scroll_offset() - max_scroll).abs() < 1.0
    });
}

#[test]
fn scale_set_before_first_navigation_reaches_the_renderer() {
    // Round 1: a 2x display from the start must paint the
    // first frame at device size, not only after a resize.
    let port = start_server();
    let mut app = shell();
    app.resize_to(1024.0, 768.0, 2.0);
    open(&mut app, &url(port, "/tall"));
    assert_eq!(app.frame().width(), 2048);
    assert_eq!(app.frame().height(), 1480);
    assert_eq!(app.viewport_size(), (1024.0, 768.0, 2.0));
}

#[test]
fn resize_applies_to_a_later_navigation_on_a_reused_renderer() {
    let port = start_server();
    let mut app = shell();
    open(&mut app, &url(port, "/tall"));
    assert_eq!(app.frame().width(), 1024);
    // Leave for a trusted page, resize, and return: the
    // reused renderer must repaint at the new size.
    open(&mut app, "about:blank");
    app.resize_to(512.0, 384.0, 1.0);
    open(&mut app, &url(port, "/tall"));
    assert_eq!(app.frame().width(), 512);
    assert_eq!(app.frame().height(), 356);
}

#[test]
fn back_to_back_scrolls_present_the_final_offset() {
    let port = start_server();
    let mut app = shell();
    open(&mut app, &url(port, "/tall"));
    app.scroll_to(100.0);
    app.scroll_to(200.0);
    app.scroll_to(300.0);
    // The optimistic offset reads 300 immediately; wait
    // for the repainted frame itself (band 5, blue, at top).
    wait_view(&mut app, |app| {
        (app.scroll_offset() - 300.0).abs() < 1.0 && pixel_at(app, 2, 2) == [0, 0, 255, 255]
    });
    // Band 5 (300/60) is blue (index 5 % 3 == 2).
    assert_eq!(pixel_at(&app, 2, 2), [0, 0, 255, 255]);
}

#[test]
fn resize_during_a_failed_navigation_keeps_the_failure_page() {
    let port = start_server();
    let mut app = shell();
    open(&mut app, &url(port, "/tall"));
    assert_eq!(pixel_at(&app, 2, 2), RED);
    // A refused port on the same site: the reused renderer
    // keeps the old page retained, and the queued resize
    // repaints it — that late frame must not paint over
    // the failure page (round 2).
    let dead = {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        listener.local_addr().expect("addr").port()
    };
    app.navigate_to(&format!("http://127.0.0.1:{dead}/fail"))
        .expect("navigate");
    app.resize_to(512.0, 384.0, 1.0);
    settle_nav(&mut app);
    assert!(app.navigation_error().is_some(), "navigation failed");
    for _ in 0..40 {
        let _ = app.poll_renderer();
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(app.navigation_error().is_some());
    assert_ne!(pixel_at(&app, 2, 2), RED, "old page repainted over failure");
}

#[test]
fn late_scroll_reply_does_not_paint_over_a_trusted_page() {
    let port = start_server();
    let mut app = shell();
    open(&mut app, &url(port, "/tall"));
    app.scroll_to(600.0);
    // Deliberately no polling: the scroll reply is still
    // in flight when the trusted page replaces it.
    open(&mut app, "about:blank");
    for _ in 0..40 {
        let _ = app.poll_renderer();
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(
        pixel_at(&app, 2, 2),
        [255, 255, 255, 255],
        "trusted page overwritten by late remote repaint"
    );
}

#[test]
fn pending_scroll_does_not_follow_the_user_to_a_new_page() {
    let port = start_server();
    let mut app = shell();
    open(&mut app, &url(port, "/tall"));
    app.scroll_to(600.0);
    app.scroll_to(1200.0);
    open(&mut app, &url(port, "/tall"));
    assert_eq!(app.scroll_offset(), 0.0);
    assert_eq!(pixel_at(&app, 2, 2), RED);
}

#[test]
fn three_page_downs_with_a_reply_between_land_on_the_third() {
    let port = start_server();
    let mut app = shell();
    open(&mut app, &url(port, "/tall"));
    app.page_down();
    app.page_down();
    // First reply lands (band 14 at row 100 is blue);
    // the second target stays pending and optimistic.
    wait_view(&mut app, |app| pixel_at(app, 2, 100) == [0, 0, 255, 255]);
    app.page_down();
    // Band 37 at the top (2220/60) is green.
    wait_view(&mut app, |app| {
        (app.scroll_offset() - 2220.0).abs() < 1.0 && pixel_at(app, 2, 2) == [0, 170, 0, 255]
    });
}

/// Rendered-output evidence capture (as in `page_images`):
/// writes the scrolled `/tall` frame as a PNG to
/// `$SPIRAL_SCREENSHOT_OUT` for attaching to the PR.
#[test]
#[ignore = "evidence capture only; run explicitly with SPIRAL_SCREENSHOT_OUT set"]
fn capture_scrolled_screenshot() {
    let port = start_server();
    let mut app = shell();
    open(&mut app, &url(port, "/tall"));
    app.scroll_to(600.0);
    wait_view(&mut app, |app| pixel_at(app, 2, 2) == GREEN);
    let out = std::env::var("SPIRAL_SCREENSHOT_OUT").expect("SPIRAL_SCREENSHOT_OUT set");
    let png = spiral_render::encode_png(app.frame()).expect("PNG encodes");
    std::fs::write(&out, png).expect("screenshot written");
    assert_eq!(pixel_at(&app, 2, 2), GREEN, "scrolled band is green");
}
