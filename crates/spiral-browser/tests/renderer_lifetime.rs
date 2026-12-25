//! Integration tests for M3-60: renderer process lifetime,
//! idle grace-period reaping, process cap, crash detection and
//! reload recovery, crash-loop protection, and stopping a hung page.

#![cfg(any(unix, windows))]

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use spiral_browser::renderer_host::{RendererFailureKind, CRASH_LOOP_LIMIT};
use spiral_browser::{fixture_by_name, EnsureOutcome, RendererHost, ShellApp, WindowConfig};
use spiral_core::{IPCMessage, RendererToBrowser, TabId};

const FIXTURE_HTML: &str = "<html><head><title>Lifetime Fixture</title></head>\
    <body style=\"background-color: #2255aa\"><h1>Ready</h1></body></html>";

static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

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
                while !received.windows(4).any(|w| w == b"\r\n\r\n") {
                    match stream.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => received.extend_from_slice(&buf[..n]),
                    }
                }
                let response = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: text/html\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                    FIXTURE_HTML.len(),
                    FIXTURE_HTML
                );
                let _ = stream.write_all(response.as_bytes());
            }
        });
        Self { port }
    }

    fn url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}{path}", self.port)
    }

    fn site(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }
}

/// A loopback server that accepts connections and never replies,
/// simulating a page that stops answering.
struct HangingServer {
    port: u16,
    hold: std::sync::Arc<std::sync::Mutex<Vec<std::net::TcpStream>>>,
}

impl HangingServer {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind hanging server");
        let port = listener.local_addr().expect("hanging addr").port();
        let hold = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let hold_bg = std::sync::Arc::clone(&hold);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { break };
                if let Ok(mut guard) = hold_bg.lock() {
                    guard.push(stream);
                }
            }
        });
        Self { port, hold }
    }

    fn url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}{path}", self.port)
    }
}

impl Drop for HangingServer {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.hold.lock() {
            guard.clear();
        }
    }
}

struct RuntimeDir {
    dir: PathBuf,
}

impl RuntimeDir {
    fn new() -> Self {
        let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("sr-life-{}-{seq}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self { dir }
    }
}

impl Drop for RuntimeDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

async fn drain_until_complete(host: &mut RendererHost, site: &str) {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(!remaining.is_zero(), "timed out waiting for navigation");
        let msg = tokio::time::timeout(remaining, host.next_message(site))
            .await
            .expect("timed out waiting for renderer message")
            .expect("renderer channel closed");
        if matches!(
            msg,
            IPCMessage::RendererToBrowser(RendererToBrowser::NavigateComplete { .. })
        ) {
            break;
        }
    }
}

fn kill_pid(pid: u32) {
    #[cfg(unix)]
    let status = std::process::Command::new("kill")
        .args(["-9", &pid.to_string()])
        .status()
        .expect("spawn kill");
    #[cfg(windows)]
    let status = std::process::Command::new("taskkill")
        .args(["/PID", &pid.to_string(), "/F"])
        .status()
        .expect("spawn taskkill");
    assert!(status.success(), "kill {pid} failed");
}

fn test_shell() -> ShellApp {
    let home = fixture_by_name("alpha").expect("alpha fixture");
    ShellApp::new(
        WindowConfig {
            width: 800,
            height: 600,
            ephemeral: true,
            ..WindowConfig::default()
        },
        home,
    )
    .expect("create shell")
}

fn drive_until_presented(app: &mut ShellApp) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !app.poll_renderer() {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for shell frame"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[tokio::test]
async fn idle_grace_period_and_renderer_cap() {
    let runtime = RuntimeDir::new();
    let server_a = FixtureServer::start();
    let server_b = FixtureServer::start();
    let server_c = FixtureServer::start();
    let program = env!("CARGO_BIN_EXE_spiral-renderer");
    let mut host = RendererHost::new(program, &runtime.dir, Vec::new(), None).expect("host");
    host.set_idle_grace_period(Duration::from_millis(120));
    host.set_max_renderers(2);

    let tab = TabId(1);
    let url_a = server_a.url("/a");
    let url_b = server_b.url("/b");
    let url_c = server_c.url("/c");

    // Visit site A, then site B: A stays alive briefly for fast back.
    assert!(matches!(
        host.ensure_renderer(tab, &url_a, (800.0, 600.0))
            .await
            .unwrap(),
        EnsureOutcome::Spawned { .. }
    ));
    drain_until_complete(&mut host, &server_a.site()).await;
    assert_eq!(host.renderer_count(), 1);

    assert!(matches!(
        host.ensure_renderer(tab, &url_b, (800.0, 600.0))
            .await
            .unwrap(),
        EnsureOutcome::Spawned { .. }
    ));
    drain_until_complete(&mut host, &server_b.site()).await;
    assert_eq!(host.renderer_count(), 2);

    // Going back to A within the grace period reuses A.
    assert!(matches!(
        host.ensure_renderer(tab, &url_a, (800.0, 600.0))
            .await
            .unwrap(),
        EnsureOutcome::Reused { .. }
    ));
    drain_until_complete(&mut host, &server_a.site()).await;
    assert_eq!(host.renderer_count(), 2);

    // Visiting C hits the cap (2) and evicts the idle B renderer.
    assert!(matches!(
        host.ensure_renderer(tab, &url_c, (800.0, 600.0))
            .await
            .unwrap(),
        EnsureOutcome::Spawned { .. }
    ));
    drain_until_complete(&mut host, &server_c.site()).await;
    assert_eq!(host.renderer_count(), 2);

    // After the grace period expires, idle A is reaped, leaving only C.
    tokio::time::sleep(Duration::from_millis(180)).await;
    let reaped = host.reap_idle_renderers().await;
    assert_eq!(reaped, 1);
    assert_eq!(host.renderer_count(), 1);

    // Leaving the page detaches the tab and reaps C after the grace period.
    host.leave_page(tab);
    tokio::time::sleep(Duration::from_millis(180)).await;
    let reaped = host.reap_idle_renderers().await;
    assert_eq!(reaped, 1);
    assert_eq!(host.renderer_count(), 0);

    host.shutdown().await;
}

#[tokio::test]
async fn crash_loop_stops_restarting_after_limit() {
    let runtime = RuntimeDir::new();
    let server = FixtureServer::start();
    let program = env!("CARGO_BIN_EXE_spiral-renderer");
    let mut host = RendererHost::new(program, &runtime.dir, Vec::new(), None).expect("host");

    let tab = TabId(1);
    let url = server.url("/crash");
    let site = server.site();

    for attempt in 0..CRASH_LOOP_LIMIT {
        host.ensure_renderer(tab, &url, (800.0, 600.0))
            .await
            .unwrap_or_else(|e| panic!("attempt {attempt} should spawn: {e}"));
        drain_until_complete(&mut host, &site).await;
        let pids = host.renderer_pids();
        assert_eq!(pids.len(), 1);
        kill_pid(pids[0]);
        // Give the OS a moment to reap/exit the killed child.
        tokio::time::sleep(Duration::from_millis(100)).await;
        let died = host.prune_dead_renderers().await;
        assert_eq!(died, vec![site.clone()]);
    }

    assert!(host.is_crash_looped(&site));
    let err = host
        .ensure_renderer(tab, &url, (800.0, 600.0))
        .await
        .expect_err("crash loop must refuse further restarts");
    assert!(
        err.to_string().contains("crash loop"),
        "expected crash loop error, got: {err}"
    );
    assert_eq!(host.renderer_count(), 0);

    host.shutdown().await;
}

#[test]
fn window_reports_renderer_crash_and_reloads() {
    let server = FixtureServer::start();
    let url = server.url("/page");
    let mut app = test_shell();

    app.navigate_to(&url).expect("navigate");
    drive_until_presented(&mut app);
    assert_eq!(app.renderer_count(), 1);
    let pids = app.renderer_pids();
    assert_eq!(pids.len(), 1);
    let old_pid = pids[0];

    kill_pid(old_pid);

    let deadline = Instant::now() + Duration::from_secs(5);
    while app.navigation_error().is_none() {
        app.poll_renderer();
        assert!(
            Instant::now() < deadline,
            "timed out waiting for window to notice renderer crash"
        );
        std::thread::sleep(Duration::from_millis(30));
    }
    assert_eq!(app.renderer_count(), 0);

    // Reloading spawns a fresh renderer and presents the page again.
    app.reload().expect("reload after crash");
    drive_until_presented(&mut app);
    assert!(app.navigation_error().is_none());
    assert_eq!(app.renderer_count(), 1);
    assert_eq!(app.current_url(), url);
    let new_pids = app.renderer_pids();
    assert_eq!(new_pids.len(), 1);
    assert_ne!(new_pids[0], old_pid);
}

#[test]
fn window_stops_unresponsive_page() {
    let hanging = HangingServer::start();
    let good = FixtureServer::start();
    let hanging_url = hanging.url("/hang");
    let good_url = good.url("/ok");
    let mut app = test_shell();

    app.navigate_to(&hanging_url).expect("navigate hanging");
    assert!(app.navigation_in_flight());
    std::thread::sleep(Duration::from_millis(150));

    assert!(
        app.stop_loading(),
        "stop_loading should cancel in-flight load"
    );
    assert!(!app.navigation_in_flight());

    // The hung renderer process should be shut down.
    let deadline = Instant::now() + Duration::from_secs(5);
    while app.renderer_count() > 0 {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for stopped renderer to exit"
        );
        std::thread::sleep(Duration::from_millis(30));
    }

    // Subsequent navigation still works normally.
    app.navigate_to(&good_url).expect("navigate good");
    drive_until_presented(&mut app);
    assert_eq!(app.current_url(), good_url);
    assert_eq!(app.renderer_count(), 1);
}

#[cfg(unix)]
fn os_pids_matching(needle: &str) -> Vec<u32> {
    let output = std::process::Command::new("pgrep")
        .args(["-f", needle])
        .output()
        .expect("run pgrep");
    if !output.status.success() {
        return Vec::new();
    }
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| line.trim().parse::<u32>().ok())
        .collect()
}

#[tokio::test]
async fn cancelling_spawn_does_not_orphan_renderer_process() {
    let runtime = RuntimeDir::new();
    let server = FixtureServer::start();
    let program = env!("CARGO_BIN_EXE_spiral-renderer");
    let mut host = RendererHost::new(program, &runtime.dir, Vec::new(), None).expect("host");
    let tab = TabId(1);
    let url = server.url("/cancel");

    // Race real renderer spawn against a short timeout to exercise
    // dropping the future mid-spawn_blocking / mid-handshake.
    let mut saw_cancelled = false;
    for delay_ms in [1_u64, 2, 5] {
        let mut cancelled = false;
        tokio::select! {
            _ = host.ensure_renderer(tab, &url, (800.0, 600.0)) => {}
            _ = tokio::time::sleep(Duration::from_millis(delay_ms)) => {
                cancelled = true;
            }
        }
        if cancelled {
            saw_cancelled = true;
        } else {
            host.shutdown().await;
        }
        assert_eq!(host.renderer_count(), 0);
        let needle = runtime.dir.to_string_lossy().into_owned();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            #[cfg(unix)]
            let alive = !os_pids_matching(&needle).is_empty();
            #[cfg(not(unix))]
            let alive = false;
            let entries = std::fs::read_dir(&runtime.dir)
                .map(|mut d| d.next().is_some())
                .unwrap_or(false);
            if !alive && !entries {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for cancelled spawn cleanup (alive={alive}, entries={entries})"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        if saw_cancelled {
            break;
        }
    }

    host.shutdown().await;
}

#[test]
fn superseded_load_on_same_site_does_not_present_stale_frame() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind slow/fast server");
    let port = listener.local_addr().expect("addr").port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            std::thread::spawn(move || {
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                let mut buf = [0u8; 4096];
                let mut received: Vec<u8> = Vec::new();
                while !received.windows(4).any(|w| w == b"\r\n\r\n") {
                    match stream.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => received.extend_from_slice(&buf[..n]),
                    }
                }
                let req = String::from_utf8_lossy(&received);
                let first_line = req.lines().next().unwrap_or("");
                let body = if first_line.contains(" /slow ") {
                    std::thread::sleep(Duration::from_millis(300));
                    "<html><head><title>Slow A</title></head><body><h1>Slow A</h1></body></html>"
                } else {
                    "<html><head><title>Fast B</title></head><body><h1>Fast B</h1></body></html>"
                };
                let response = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: text/html\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(response.as_bytes());
            });
        }
    });

    let slow_url = format!("http://127.0.0.1:{port}/slow");
    let fast_url = format!("http://127.0.0.1:{port}/fast");
    let mut app = test_shell();

    app.navigate_to(&slow_url).expect("navigate slow");
    std::thread::sleep(Duration::from_millis(50));
    app.navigate_to("about:blank")
        .expect("leave for about:blank");
    app.navigate_to(&fast_url).expect("navigate fast");
    drive_until_presented(&mut app);

    assert_eq!(app.current_url(), fast_url);
    assert_eq!(app.document_title().as_deref(), Some("Fast B"));

    std::thread::sleep(Duration::from_millis(350));
    app.poll_renderer();
    assert_eq!(app.current_url(), fast_url);
    assert_eq!(app.document_title().as_deref(), Some("Fast B"));
}

#[test]
fn stop_over_loaded_page_shows_stopped_page_and_stays_interactive() {
    let good = FixtureServer::start();
    let hanging = HangingServer::start();
    let url_a = good.url("/a");
    let url_b = hanging.url("/hang");
    let mut app = test_shell();

    app.navigate_to(&url_a).expect("navigate a");
    drive_until_presented(&mut app);
    assert_eq!(app.current_url(), url_a);

    app.navigate_to(&url_b).expect("navigate hanging b");
    std::thread::sleep(Duration::from_millis(100));
    assert!(app.stop_loading(), "stop_loading should cancel b");
    assert!(!app.navigation_in_flight());
    assert_eq!(app.current_url(), url_b);
    assert_eq!(app.document_title().as_deref(), Some("Stopped"));

    app.resize_to(900.0, 700.0, 1.0);
    app.poll_renderer();
    assert!(
        app.navigation_error().is_none(),
        "resizing stopped page must not fail with no page to repaint: {:?}",
        app.navigation_error()
    );

    app.navigate_to(&url_a).expect("navigate a again");
    drive_until_presented(&mut app);
    assert_eq!(app.current_url(), url_a);
}

#[test]
fn crash_during_hover_exchange_is_reported() {
    let server = FixtureServer::start();
    let url = server.url("/hover");
    let mut app = test_shell();

    app.navigate_to(&url).expect("navigate");
    drive_until_presented(&mut app);
    let pids = app.renderer_pids();
    assert_eq!(pids.len(), 1);
    kill_pid(pids[0]);

    let deadline = Instant::now() + Duration::from_secs(5);
    while app.navigation_error().is_none() {
        app.hover_at(100.0, 100.0);
        app.poll_renderer();
        assert!(
            Instant::now() < deadline,
            "timed out waiting for hover crash report"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(app.document_title().as_deref(), Some("Page stopped"));
}

#[test]
fn reload_after_crash_preserves_history_and_initiator() {
    let server_a = TcpListener::bind("127.0.0.1:0").expect("bind a");
    let port_a = server_a.local_addr().expect("addr a").port();

    let server_b = TcpListener::bind("127.0.0.1:0").expect("bind b");
    let port_b = server_b.local_addr().expect("addr b").port();
    let b_cookies = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let b_cookies_bg = std::sync::Arc::clone(&b_cookies);

    let url_b = format!("http://127.0.0.1:{port_b}/b");
    let url_b_for_a = url_b.clone();
    std::thread::spawn(move || {
        for stream in server_a.incoming() {
            let Ok(mut stream) = stream else { break };
            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
            let mut buf = [0u8; 4096];
            let mut received: Vec<u8> = Vec::new();
            while !received.windows(4).any(|w| w == b"\r\n\r\n") {
                match stream.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => received.extend_from_slice(&buf[..n]),
                }
            }
            let body = format!(
                "<html><head><title>Page A</title></head><body style=\"margin:0\">\
                 <a href=\"{url_b_for_a}\" style=\"display:block;width:400px;height:200px\">Go B</a>\
                 </body></html>"
            );
            let response = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: text/html\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = stream.write_all(response.as_bytes());
        }
    });

    std::thread::spawn(move || {
        for stream in server_b.incoming() {
            let Ok(mut stream) = stream else { break };
            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
            let mut buf = [0u8; 4096];
            let mut received: Vec<u8> = Vec::new();
            while !received.windows(4).any(|w| w == b"\r\n\r\n") {
                match stream.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => received.extend_from_slice(&buf[..n]),
                }
            }
            let req = String::from_utf8_lossy(&received);
            let cookie = req
                .lines()
                .find_map(|line| {
                    let (name, val) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("cookie")
                        .then(|| val.trim().to_string())
                })
                .unwrap_or_default();
            if let Ok(mut guard) = b_cookies_bg.lock() {
                guard.push(cookie);
            }
            let body = "<html><head><title>Page B</title></head><body><h1>B</h1></body></html>";
            let response = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: text/html\r\nset-cookie: strict_tok=secret; SameSite=Strict; Path=/\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = stream.write_all(response.as_bytes());
        }
    });

    let server_c = FixtureServer::start();
    let url_a = format!("http://localhost:{port_a}/a");
    let url_c = server_c.url("/c");
    let mut app = test_shell();

    // Seed the SameSite=Strict cookie on B via a direct visit.
    app.navigate_to(&url_b).expect("seed b");
    drive_until_presented(&mut app);

    app.navigate_to(&url_a).expect("navigate a");
    drive_until_presented(&mut app);

    app.click_at(50.0, 50.0);
    drive_until_presented(&mut app);
    assert_eq!(app.current_url(), url_b);

    app.navigate_to(&url_c).expect("navigate c");
    drive_until_presented(&mut app);
    assert_eq!(app.current_url(), url_c);

    assert!(app.go_back(), "should go back to B");
    drive_until_presented(&mut app);
    assert_eq!(app.current_url(), url_b);
    assert!(app.can_go_back());
    assert!(app.can_go_forward());

    let pids = app.renderer_pids();
    assert!(!pids.is_empty());
    for pid in pids {
        kill_pid(pid);
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    while app.navigation_error().is_none() {
        app.poll_renderer();
        assert!(
            Instant::now() < deadline,
            "timed out waiting for crash notice"
        );
        std::thread::sleep(Duration::from_millis(20));
    }

    app.reload().expect("reload after crash");
    drive_until_presented(&mut app);
    assert_eq!(app.current_url(), url_b);
    assert!(app.can_go_back(), "back history must remain");
    assert!(
        app.can_go_forward(),
        "forward history to C must not be discarded by crash reload"
    );
    let recorded = b_cookies.lock().expect("lock cookies");
    assert_eq!(
        recorded.last().map(String::as_str),
        Some(""),
        "reload after crash must keep cross-site initiator and withhold SameSite=Strict cookie, got: {recorded:?}"
    );
}

#[tokio::test]
async fn typed_failure_classification_distinguishes_cap_from_crash() {
    let runtime = RuntimeDir::new();
    let server_a = FixtureServer::start();
    let server_b = FixtureServer::start();
    let program = env!("CARGO_BIN_EXE_spiral-renderer");
    let mut host = RendererHost::new(program, &runtime.dir, Vec::new(), None).expect("host");
    host.set_max_renderers(1);

    let url_a = server_a.url("/a");
    let url_b = server_b.url("/b");
    host.ensure_renderer(TabId(1), &url_a, (800.0, 600.0))
        .await
        .expect("tab 1 spawns");
    drain_until_complete(&mut host, &server_a.site()).await;

    let err = host
        .ensure_renderer(TabId(2), &url_b, (800.0, 600.0))
        .await
        .expect_err("cap reached");
    assert!(err.to_string().contains("cap"));
    assert_eq!(
        host.take_last_failure_kind(),
        None,
        "process-cap refusal must not classify as a renderer crash"
    );
    let _ = RendererFailureKind::ProcessStopped;

    host.shutdown().await;
}

#[test]
fn reload_after_stopping_click_preserves_history_and_initiator() {
    let hanging = HangingServer::start();
    let hang_url = hanging.url("/hang");

    let server_a = TcpListener::bind("127.0.0.1:0").expect("bind a");
    let port_a = server_a.local_addr().expect("addr a").port();

    let server_b = TcpListener::bind("127.0.0.1:0").expect("bind b");
    let port_b = server_b.local_addr().expect("addr b").port();
    let b_cookies = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let b_cookies_bg = std::sync::Arc::clone(&b_cookies);

    let url_b = format!("http://127.0.0.1:{port_b}/b");
    let url_b_for_a = url_b.clone();
    std::thread::spawn(move || {
        for stream in server_a.incoming() {
            let Ok(mut stream) = stream else { break };
            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
            let mut buf = [0u8; 4096];
            let mut received: Vec<u8> = Vec::new();
            while !received.windows(4).any(|w| w == b"\r\n\r\n") {
                match stream.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => received.extend_from_slice(&buf[..n]),
                }
            }
            let body = format!(
                "<html><head><title>Page A</title></head><body style=\"margin:0\">\
                 <a href=\"{url_b_for_a}\" style=\"display:block;width:400px;height:200px\">Go B</a>\
                 </body></html>"
            );
            let response = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: text/html\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = stream.write_all(response.as_bytes());
        }
    });

    std::thread::spawn(move || {
        for stream in server_b.incoming() {
            let Ok(mut stream) = stream else { break };
            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
            let mut buf = [0u8; 4096];
            let mut received: Vec<u8> = Vec::new();
            while !received.windows(4).any(|w| w == b"\r\n\r\n") {
                match stream.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => received.extend_from_slice(&buf[..n]),
                }
            }
            let req = String::from_utf8_lossy(&received);
            let cookie = req
                .lines()
                .find_map(|line| {
                    let (name, val) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("cookie")
                        .then(|| val.trim().to_string())
                })
                .unwrap_or_default();
            if let Ok(mut guard) = b_cookies_bg.lock() {
                guard.push(cookie);
            }
            let body = format!(
                "<html><head><title>Page B</title></head><body style=\"margin:0\">\
                 <a href=\"{hang_url}\" style=\"display:block;width:400px;height:200px\">Go Hang</a>\
                 </body></html>"
            );
            let response = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: text/html\r\nset-cookie: strict_tok=secret; SameSite=Strict; Path=/\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = stream.write_all(response.as_bytes());
        }
    });

    let server_c = FixtureServer::start();
    let url_a = format!("http://localhost:{port_a}/a");
    let url_c = server_c.url("/c");
    let mut app = test_shell();

    // Seed the SameSite=Strict cookie on B via a direct visit.
    app.navigate_to(&url_b).expect("seed b");
    drive_until_presented(&mut app);

    app.navigate_to(&url_a).expect("navigate a");
    drive_until_presented(&mut app);

    app.click_at(50.0, 50.0);
    drive_until_presented(&mut app);
    assert_eq!(app.current_url(), url_b);

    app.navigate_to(&url_c).expect("navigate c");
    drive_until_presented(&mut app);
    assert_eq!(app.current_url(), url_c);

    assert!(app.go_back(), "should go back to B");
    drive_until_presented(&mut app);
    assert_eq!(app.current_url(), url_b);
    assert!(app.can_go_back());
    assert!(app.can_go_forward());

    // Click the link to the hanging server, then stop it immediately.
    app.click_at(50.0, 50.0);
    assert!(app.navigation_in_flight());
    std::thread::sleep(Duration::from_millis(100));
    assert!(app.stop_loading(), "stop_loading should cancel click");
    assert!(!app.navigation_in_flight());
    assert_eq!(app.current_url(), url_b);

    // Reloading must reload B as a history reload: keeping forward
    // history to C and withholding SameSite=Strict cookies.
    app.reload().expect("reload after stopped click");
    drive_until_presented(&mut app);
    assert_eq!(app.current_url(), url_b);
    assert!(app.can_go_back(), "back history must remain");
    assert!(
        app.can_go_forward(),
        "forward history to C must not be discarded by stopped click reload"
    );
    let recorded = b_cookies.lock().expect("lock cookies");
    assert_eq!(
        recorded.last().map(String::as_str),
        Some(""),
        "reload after stopped click must keep cross-site initiator and withhold SameSite=Strict cookie, got: {recorded:?}"
    );
}

#[test]
fn crash_during_click_is_reported() {
    let server = FixtureServer::start();
    let url = server.url("/click-crash");
    let mut app = test_shell();

    app.navigate_to(&url).expect("navigate");
    drive_until_presented(&mut app);
    let pids = app.renderer_pids();
    assert_eq!(pids.len(), 1);
    kill_pid(pids[0]);

    // Click immediately without waiting for the 250 ms worker tick.
    let deadline = Instant::now() + Duration::from_secs(5);
    while app.navigation_error().is_none() {
        app.click_at(50.0, 50.0);
        app.poll_renderer();
        assert!(
            Instant::now() < deadline,
            "timed out waiting for click crash report"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(app.document_title().as_deref(), Some("Page stopped"));
    assert_eq!(app.renderer_count(), 0);
}

#[test]
fn window_stops_unresponsive_form_submission() {
    let hanging = HangingServer::start();
    let good = FixtureServer::start();
    let hang_action = hanging.url("/submit-hang");
    let good_url = good.url("/ok");

    let form_server = TcpListener::bind("127.0.0.1:0").expect("bind form server");
    let form_port = form_server.local_addr().expect("form addr").port();
    let form_url = format!("http://127.0.0.1:{form_port}/form");
    std::thread::spawn(move || {
        for stream in form_server.incoming() {
            let Ok(mut stream) = stream else { break };
            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
            let mut buf = [0u8; 4096];
            let mut received: Vec<u8> = Vec::new();
            while !received.windows(4).any(|w| w == b"\r\n\r\n") {
                match stream.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => received.extend_from_slice(&buf[..n]),
                }
            }
            let body = format!(
                "<html><head><title>Form</title></head><body style=\"margin:0\">\
                 <form action=\"{hang_action}\" method=\"get\">\
                 <input type=\"text\" name=\"q\" style=\"display:block;width:300px;height:40px\">\
                 </form></body></html>"
            );
            let response = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: text/html\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = stream.write_all(response.as_bytes());
        }
    });

    let mut app = test_shell();
    app.navigate_to(&form_url).expect("navigate form");
    drive_until_presented(&mut app);

    app.click_at(50.0, 20.0);
    assert!(app.field_focused(), "form input should be focused");
    app.type_into_field("hello");
    app.press_field_key(spiral_core::FieldKey::Enter);
    assert!(
        app.navigation_in_flight(),
        "form submission should run asynchronously in flight"
    );

    std::thread::sleep(Duration::from_millis(100));
    assert!(
        app.stop_loading(),
        "stop_loading should cancel unresponsive form submission"
    );
    assert!(!app.navigation_in_flight());
    assert_eq!(app.document_title().as_deref(), Some("Stopped"));

    let deadline = Instant::now() + Duration::from_secs(5);
    while app.renderer_count() > 0 {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for stopped form renderer to exit"
        );
        std::thread::sleep(Duration::from_millis(30));
    }

    app.navigate_to(&good_url).expect("navigate good");
    drive_until_presented(&mut app);
    assert_eq!(app.current_url(), good_url);
}

#[test]
fn escape_stops_in_flight_form_submission_while_field_focused() {
    let hanging = HangingServer::start();
    let hang_action = hanging.url("/submit-hang");

    let form_server = TcpListener::bind("127.0.0.1:0").expect("bind form server");
    let form_port = form_server.local_addr().expect("form addr").port();
    let form_url = format!("http://127.0.0.1:{form_port}/form");
    std::thread::spawn(move || {
        for stream in form_server.incoming() {
            let Ok(mut stream) = stream else { break };
            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
            let mut buf = [0u8; 4096];
            let mut received: Vec<u8> = Vec::new();
            while !received.windows(4).any(|w| w == b"\r\n\r\n") {
                match stream.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => received.extend_from_slice(&buf[..n]),
                }
            }
            let body = format!(
                "<html><head><title>Form</title></head><body style=\"margin:0\">\
                 <form action=\"{hang_action}\" method=\"get\">\
                 <input type=\"text\" name=\"q\" style=\"display:block;width:300px;height:40px\">\
                 </form></body></html>"
            );
            let response = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: text/html\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = stream.write_all(response.as_bytes());
        }
    });

    let mut app = test_shell();
    app.navigate_to(&form_url).expect("navigate form");
    drive_until_presented(&mut app);

    app.click_at(50.0, 20.0);
    assert!(app.field_focused(), "form input should be focused");
    app.type_into_field("hello");
    app.press_field_key(spiral_core::FieldKey::Enter);
    assert!(
        app.navigation_in_flight(),
        "form submission should be in flight"
    );
    assert!(
        app.field_focused(),
        "field_focused remains true until load settles or stops"
    );

    assert!(
        !app.handle_escape_key(),
        "Escape during in-flight form submission must not exit the window"
    );
    assert!(!app.navigation_in_flight());
    assert!(!app.field_focused());
    assert_eq!(app.document_title().as_deref(), Some("Stopped"));
}
