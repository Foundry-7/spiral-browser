//! Integration test: the first frame presents before
//! subresource settle, and agent navigation waits for
//! settle (M3-87, ADR 0050).
//!
//! Drives the shell (and an `AgentPageSession`) through
//! real renderer processes against a loopback server whose
//! image endpoint holds its response until the test
//! releases it. The shell must present the page — title
//! adopted, heading drawn, no image pixels — while the
//! image is still in flight; the settled repaint then
//! draws the image in place, and the following navigation
//! and scroll prove no late frame or completion leaked
//! into another exchange. The agent drive, by contrast,
//! must not return until the gate is released.
//!
//! Review regressions (shortened per-phase timeouts drive
//! the real worker through its bounds): a link click's
//! navigation must not be cut off by the click-answer
//! bound once it is settling, and a frame kept after a
//! settle timeout must stay presented across a following
//! scroll/resize instead of being replaced by a failure
//! page.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use spiral_browser::mcp::{located_renderer_program, AgentPageSession, AgentRendererConfig};
use spiral_browser::window::NavigationTimeouts;
use spiral_browser::{fixture_by_name, ShellApp, WindowConfig};
use spiral_net::EgressPolicy;

const RED: [u8; 4] = [255, 0, 0, 255];
const GREEN: [u8; 4] = [0, 170, 0, 255];

/// The slow-image gate: the image endpoint records that its
/// request arrived, then holds the response until the test
/// releases it (bounded, so a failed test cannot wedge the
/// server thread forever).
struct Gate {
    released: Mutex<bool>,
    released_cond: Condvar,
    image_requests: Mutex<usize>,
}

impl Gate {
    fn new() -> Self {
        Self {
            released: Mutex::new(false),
            released_cond: Condvar::new(),
            image_requests: Mutex::new(0),
        }
    }

    fn note_image_request(&self) {
        *self.image_requests.lock().expect("request lock") += 1;
    }

    fn image_requested(&self) -> bool {
        *self.image_requests.lock().expect("request lock") > 0
    }

    /// Hold until released (at most ~8s, inside the loader
    /// budget the test's early-frame observation relies on).
    fn wait_released(&self) {
        let deadline = Instant::now() + Duration::from_secs(8);
        let mut released = self.released.lock().expect("release lock");
        while !*released && Instant::now() < deadline {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let (guard, _) = self
                .released_cond
                .wait_timeout(released, remaining.min(Duration::from_millis(200)))
                .expect("gate wait");
            released = guard;
        }
    }

    fn release(&self) {
        *self.released.lock().expect("release lock") = true;
        self.released_cond.notify_all();
    }
}

fn red_png() -> Vec<u8> {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../spiral-imagedecoder/tests/fixtures/red.png"
    );
    std::fs::read(path).expect("red.png fixture reads")
}

fn slow_page() -> Vec<u8> {
    // A heading the first frame must already show, an 8x8
    // image that draws only at settle, and trailing height
    // so the page is a page before the image arrives.
    "<html><head><title>First Frame</title></head><body>\
     <h1>FirstFrameVisible</h1>\
     <img src=\"/slow.png\" width=\"8\" height=\"8\" alt=\"\">\
     <div style=\"height:2000px\"></div>\
     </body></html>"
        .to_string()
        .into_bytes()
}

fn link_home_page() -> Vec<u8> {
    // The window_links geometry: a 60px band, then the
    // green link band (click mid-band at y=90).
    "<html><head><title>Link Home</title></head><body>\
     <div style=\"height:60px;background-color:#ff0000\">top-band</div>\
     <a href=\"/slow\" style=\"display:block;height:60px;background-color:#00aa00\">go-slow</a>\
     <div style=\"height:600px\"></div>\
     </body></html>"
        .to_string()
        .into_bytes()
}

fn plain_tall_page() -> Vec<u8> {
    let mut body = String::new();
    let colours = ["#ff0000", "#00aa00", "#0000ff"];
    for i in 0..40 {
        body.push_str(&format!(
            "<div style=\"height:60px;background-color:{}\">marker-{i}</div>",
            colours[i % 3]
        ));
    }
    format!(
        "<html><head><title>Plain</title></head>\
         <body style=\"margin:0\">{body}</body></html>"
    )
    .into_bytes()
}

fn start_server(gate: Arc<Gate>) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let png = Arc::new(red_png());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let gate = Arc::clone(&gate);
            let png = Arc::clone(&png);
            std::thread::spawn(move || {
                let _ = stream.set_read_timeout(Some(Duration::from_secs(15)));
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
                let (content_type, body) = match path.as_str() {
                    "/slow" => ("text/html", slow_page()),
                    "/link-home" => ("text/html", link_home_page()),
                    "/plain-tall" => ("text/html", plain_tall_page()),
                    "/slow.png" => {
                        gate.note_image_request();
                        gate.wait_released();
                        ("image/png", (*png).clone())
                    }
                    _ => ("text/plain", b"not found".to_vec()),
                };
                let head = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: {content_type}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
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

fn shell_with_timeouts(navigation_timeouts: NavigationTimeouts) -> ShellApp {
    ShellApp::new(
        WindowConfig {
            ephemeral: true,
            navigation_timeouts,
            ..WindowConfig::default()
        },
        fixture_by_name("alpha").expect("alpha fixture"),
    )
    .expect("shell app")
}

fn pixel_at(app: &ShellApp, x: usize, y: usize) -> [u8; 4] {
    let frame = app.frame();
    frame.pixels()[y * frame.width() as usize + x]
}

fn has_exact(app: &ShellApp, wanted: [u8; 4]) -> bool {
    app.frame().pixels().contains(&wanted)
}

fn has_dark_text(app: &ShellApp) -> bool {
    app.frame()
        .pixels()
        .iter()
        .any(|px| px[0] < 100 && px[1] < 100 && px[2] < 100)
}

/// The early frame is presented: the remote page's title is
/// adopted and its heading drawn, but no image pixel yet.
fn early_presented(app: &ShellApp) -> bool {
    app.document_title().as_deref() == Some("First Frame")
        && has_dark_text(app)
        && !has_exact(app, RED)
}

fn poll_until(app: &mut ShellApp, ready: impl Fn(&ShellApp) -> bool, what: &str) {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let _ = app.poll_renderer();
        if ready(app) {
            return;
        }
        assert!(Instant::now() < deadline, "{what} never landed");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn settle_nav(app: &mut ShellApp) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while app.navigation_in_flight() {
        let _ = app.poll_renderer();
        assert!(Instant::now() < deadline, "navigation did not settle");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn first_frame_presents_before_the_slow_image_settles() {
    let gate = Arc::new(Gate::new());
    let port = start_server(Arc::clone(&gate));
    let mut app = shell();

    app.navigate_to(&url(port, "/slow")).expect("navigate");
    // The heading presents while the gate still holds the
    // image response: first paint did not wait for settle.
    poll_until(&mut app, early_presented, "early first frame");
    assert_eq!(
        app.document_title().as_deref(),
        Some("First Frame"),
        "early frame adopted as the presented page"
    );
    assert!(
        !gate.image_requested() || !has_exact(&app, RED),
        "no image pixels before the gated response arrives"
    );

    // The renderer asks for the image after first paint and
    // still presents the early frame while it is in flight.
    let deadline = Instant::now() + Duration::from_secs(10);
    while !gate.image_requested() {
        let _ = app.poll_renderer();
        assert!(
            Instant::now() < deadline,
            "renderer never requested the slow image"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        early_presented(&app),
        "page still presented without the image while its load is in flight"
    );

    gate.release();
    poll_until(&mut app, |app| has_exact(app, RED), "settled image repaint");
    settle_nav(&mut app);
    assert_eq!(app.navigation_error(), None, "slow navigation");
    assert!(has_exact(&app, RED), "the image appears when it arrives");

    // No late frame/completion leaked into the next
    // exchanges: a fresh navigation and a scroll view
    // repaint both land cleanly on the new page.
    app.navigate_to(&url(port, "/plain-tall"))
        .expect("navigate plain");
    settle_nav(&mut app);
    assert_eq!(app.navigation_error(), None, "plain navigation");
    assert_eq!(pixel_at(&app, 2, 2), RED, "first band at top");
    app.scroll_to(600.0);
    poll_until(
        &mut app,
        |app| pixel_at(app, 2, 2) == GREEN,
        "scroll repaint after settle",
    );
    assert!((app.scroll_offset() - 600.0).abs() < 1.0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn agent_navigation_waits_for_subresource_settle() {
    let gate = Arc::new(Gate::new());
    let port = start_server(Arc::clone(&gate));
    let target = url(port, "/slow");
    let mut nav_session = AgentPageSession::with_config(AgentRendererConfig {
        program: located_renderer_program(),
        runtime_dir: std::env::temp_dir()
            .join(format!("spiral-first-frame-agent-{}", std::process::id())),
        profile_dir: None,
        cookie_store: None,
        broker_egress: Some(
            EgressPolicy::confined()
                .with_allowed_hosts(["127.0.0.1"])
                .with_allowed_ports([port])
                .with_loopback_allowed(true),
        ),
    })
    .expect("agent session");

    let handle = tokio::spawn(async move {
        let result = nav_session.navigate(&target).await;
        (result, nav_session)
    });

    // The renderer has sent its early frame and is loading
    // the gated image; the agent wait must still be pending.
    let deadline = Instant::now() + Duration::from_secs(10);
    while !gate.image_requested() {
        assert!(
            Instant::now() < deadline,
            "renderer never requested the slow image"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(
        !handle.is_finished(),
        "agent navigation returned on first paint instead of waiting for settle"
    );

    gate.release();
    let (result, mut session) = handle.await.expect("agent navigation task");
    let loaded = result.expect("agent navigate settles");
    assert!(loaded.contains("loaded"), "{loaded}");
    assert_eq!(
        session.current_final_url(),
        Some(url(port, "/slow").as_str())
    );
    let snapshot = session.snapshot(None).await.expect("snapshot");
    assert!(
        snapshot.contains("FirstFrameVisible"),
        "settled page snapshot: {snapshot}"
    );
}

/// Review regression (M3-87 review issue 1): a click whose
/// navigation is still settling when the click-answer
/// bound expires must not be cut off. The old drive
/// wrapped the whole click wait — navigation included —
/// in one timeout that could fire before the navigation's
/// own first-frame/settle bounds, dropping the wait and
/// leaving the renderer sending into the next exchange.
/// Here the click-answer bound (1.5s) expires while the
/// gated image is still in flight: the navigation must
/// still be in flight, then settle normally on release,
/// with its renderer alive for a following scroll.
#[test]
fn click_navigation_settle_outlives_the_click_answer_bound() {
    let gate = Arc::new(Gate::new());
    let port = start_server(Arc::clone(&gate));
    let mut app = shell_with_timeouts(NavigationTimeouts {
        click_answer: Duration::from_millis(1500),
        first_frame: Duration::from_secs(10),
        settle: Duration::from_secs(10),
    });

    app.navigate_to(&url(port, "/link-home"))
        .expect("navigate link home");
    settle_nav(&mut app);
    assert_eq!(app.navigation_error(), None, "link home navigation");
    assert_eq!(app.document_title().as_deref(), Some("Link Home"));

    let clicked_at = Instant::now();
    app.click_at(20.0, 90.0);
    poll_until(&mut app, early_presented, "click navigation early frame");

    // Past the click-answer bound, with the image still
    // gated: the navigation's settle owns the wait now.
    let past_answer = clicked_at + Duration::from_secs(2);
    while Instant::now() < past_answer {
        let _ = app.poll_renderer();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        app.navigation_in_flight(),
        "click navigation was cut off when the click-answer bound expired"
    );
    assert_eq!(
        app.document_title().as_deref(),
        Some("First Frame"),
        "clicked page presented while settling"
    );

    gate.release();
    poll_until(&mut app, |app| has_exact(app, RED), "settled image repaint");
    settle_nav(&mut app);
    assert_eq!(app.navigation_error(), None, "click navigation");
    assert_eq!(app.current_url(), url(port, "/slow"));

    // The renderer was never stopped mid-settle: a scroll
    // repaint lands on the settled page.
    app.scroll_to(600.0);
    poll_until(
        &mut app,
        |app| (app.scroll_offset() - 600.0).abs() < 1.0,
        "scroll repaint after click settle",
    );
    assert_eq!(app.navigation_error(), None, "scroll after click settle");
}

/// Review regression (M3-87 review issue 2): when the
/// settle bound expires after a first frame, the worker
/// stops the renderer and keeps the presented frame. A
/// following scroll (or resize) asks for a repaint from a
/// renderer that no longer exists; that must be a no-op
/// keeping the page, not a failure page replacing it.
#[test]
fn scroll_after_a_settle_timeout_keeps_the_presented_frame() {
    let gate = Arc::new(Gate::new());
    let port = start_server(Arc::clone(&gate));
    let mut app = shell_with_timeouts(NavigationTimeouts {
        click_answer: Duration::from_secs(30),
        first_frame: Duration::from_secs(10),
        settle: Duration::from_secs(1),
    });

    app.navigate_to(&url(port, "/slow")).expect("navigate slow");
    poll_until(&mut app, early_presented, "early first frame");
    // The image load is in flight under the gate; the 1s
    // settle bound expires without it ever arriving.
    settle_nav(&mut app);
    assert_eq!(app.navigation_error(), None, "settle-abandoned navigation");
    assert_eq!(
        app.document_title().as_deref(),
        Some("First Frame"),
        "kept frame after settle timeout"
    );
    assert!(!has_exact(&app, RED), "the gated image never arrived");

    app.scroll_to(600.0);
    // Let the view exchange (and any reply to it) land.
    let landed = Instant::now() + Duration::from_secs(2);
    while Instant::now() < landed {
        let _ = app.poll_renderer();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        app.navigation_error(),
        None,
        "scroll after settle timeout must not fail the kept page"
    );
    assert_eq!(
        app.document_title().as_deref(),
        Some("First Frame"),
        "kept frame survived the scroll"
    );
    assert!(has_dark_text(&app), "kept heading still presented");

    app.resize_to(800.0, 600.0, 1.0);
    let landed = Instant::now() + Duration::from_secs(1);
    while Instant::now() < landed {
        let _ = app.poll_renderer();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(app.navigation_error(), None, "resize after settle timeout");
    assert_eq!(
        app.document_title().as_deref(),
        Some("First Frame"),
        "kept frame survived the resize"
    );

    // No stale site or leaked message trails the abandoned
    // renderer: a fresh navigation lands cleanly.
    app.navigate_to(&url(port, "/plain-tall"))
        .expect("navigate plain after abandonment");
    settle_nav(&mut app);
    assert_eq!(app.navigation_error(), None, "plain navigation");
    assert_eq!(pixel_at(&app, 2, 2), RED, "first band at top");

    gate.release();
}
