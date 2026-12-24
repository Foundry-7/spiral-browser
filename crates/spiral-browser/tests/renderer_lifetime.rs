//! Integration tests for M3-60: renderer process lifetime,
//! idle grace-period reaping, process cap, crash detection and
//! reload recovery, crash-loop protection, and stopping a hung page.

#![cfg(any(unix, windows))]

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use spiral_browser::renderer_host::CRASH_LOOP_LIMIT;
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
