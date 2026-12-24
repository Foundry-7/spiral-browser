//! Integration test: the windowed shell renders untrusted pages
//! through per-site renderer processes (M3-19, wave I-2).
//!
//! Drives the shell's own navigate path (`ShellApp::navigate_to`
//! and `poll_renderer`, the same calls the winit loop makes)
//! headless. A loopback page must spawn exactly one renderer
//! for its site, come back as a presented frame over IPC, and
//! never enter the browser process's page session (counting
//! seam). Fixture and `about:` surfaces stay shared-trusted
//! and spawn nothing.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::time::{Duration, Instant};

use spiral_browser::{fixture_by_name, ShellApp, WindowConfig};

const REMOTE_HTML: &str = "<html><head><title>Remote Fixture</title></head>\
    <body style=\"background-color: #3366cc\"><h1>Hi</h1>\
    <p>findable content and findable again</p></body></html>";

/// One-page loopback HTTP server on an ephemeral port.
struct FixtureServer {
    port: u16,
}

impl FixtureServer {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind fixture server");
        let port = listener.local_addr().expect("fixture addr").port();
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
                let response = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: text/html\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                    REMOTE_HTML.len(),
                    REMOTE_HTML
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
    let deadline = Instant::now() + Duration::from_secs(20);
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
fn remote_page_renders_in_renderer_process_not_the_shell() {
    let server = FixtureServer::start();
    let url = server.url("/page");
    let mut app = shell();
    assert_eq!(app.renderer_count(), 0, "fixture opening spawns nothing");
    // The opening fixture load counts (proving the seam moves);
    // a remote navigation must never move it, because network
    // bytes never enter the shell session.
    let loads_before = app.session_page_loads();
    assert!(loads_before > 0, "fixture opens count as session loads");

    app.navigate_to(&url).expect("navigate remote page");
    assert_eq!(app.session_page_loads(), loads_before);

    drive_until_presented(&mut app);

    assert_eq!(app.session_page_loads(), loads_before);
    assert_eq!(app.renderer_count(), 1, "exactly one renderer for the site");
    assert_eq!(app.current_url(), url);
    assert_eq!(app.document_title().as_deref(), Some("Remote Fixture"));
    let frame = app.frame();
    // Remote pages paint the strip-subtracted viewport (M3-54).
    assert_eq!((frame.width(), frame.height()), (1024, 740));
    assert!(
        frame.pixels().contains(&[0x33, 0x66, 0xcc, 255]),
        "presented frame should carry the page's styled background"
    );
    let recent = app.history().recent(1);
    assert_eq!(recent[0].url, url);
    assert_eq!(recent[0].title, "Remote Fixture");

    // Find-in-page runs against the renderer's DOM and reports
    // back over IPC; the shell session holds no page to search.
    assert_eq!(app.find_text("findable"), (1, 2));
    assert_eq!(app.find_next(), (2, 2));
    assert_eq!(app.find_status(), (2, 2));
    app.clear_find();
    assert_eq!(app.find_status(), (0, 0));

    // A second navigation reuses the same site renderer (the
    // first navigation's completion was drained, not mistaken
    // for this one's result).
    let url2 = server.url("/second");
    app.navigate_to(&url2).expect("navigate second page");
    drive_until_presented(&mut app);
    assert_eq!(app.session_page_loads(), loads_before);
    assert_eq!(app.renderer_count(), 1);
    assert_eq!(app.current_url(), url2);
    assert!(
        app.frame().pixels().contains(&[0x33, 0x66, 0xcc, 255]),
        "second navigation should present the new frame"
    );
    assert_eq!(app.find_text("findable"), (1, 2));
}

#[test]
fn fixture_and_about_pages_spawn_no_renderer() {
    let mut app = shell();
    assert_eq!(app.renderer_count(), 0);

    app.navigate_to("spiral-fixture://beta/")
        .expect("navigate fixture");
    assert_eq!(app.renderer_count(), 0);
    assert_eq!(app.current_url(), "spiral-fixture://beta/");
    assert_eq!(app.frame().width(), 1024);

    app.navigate_to("about:blank").expect("navigate about");
    assert_eq!(app.renderer_count(), 0);
    assert_eq!(app.current_url(), "about:blank");
    // Every trusted-surface load counts (opening alpha, beta,
    // then about:blank) — the seam the remote test snapshots.
    assert_eq!(app.session_page_loads(), 3);
}

/// A remote navigation superseded by a fixture open while in
/// flight must not overwrite the fixture when its frame lands
/// (generation guard; review finding on the slice-2 head).
#[test]
fn stale_remote_frame_does_not_overwrite_fixture_opened_after() {
    let server = FixtureServer::start();
    let url = server.url("/page");
    let mut app = shell();

    app.navigate_to("spiral-fixture://beta/")
        .expect("navigate beta");
    let beta_pixels = app.frame().pixels().to_vec();

    app.navigate_to(&url).expect("navigate remote");
    assert!(app.navigation_in_flight());
    app.navigate_to("spiral-fixture://beta/")
        .expect("reopen beta over the in-flight navigation");
    let loads_after_beta = app.session_page_loads();

    // Drain the superseded navigation's result.
    let deadline = Instant::now() + Duration::from_secs(20);
    while app.navigation_in_flight() {
        app.poll_renderer();
        assert!(
            Instant::now() < deadline,
            "timed out waiting for the stale navigation to land"
        );
        std::thread::sleep(Duration::from_millis(20));
    }

    assert_eq!(app.navigation_error(), None);
    assert_eq!(app.current_url(), "spiral-fixture://beta/");
    assert_eq!(
        app.frame().pixels(),
        beta_pixels.as_slice(),
        "stale remote frame overwrote the fixture page"
    );
    assert_eq!(app.session_page_loads(), loads_after_beta);
}
