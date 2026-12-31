//! Integration test: `RendererHost` spawns confined (M3-08,
//! ADR 0037).
//!
//! Two phases, one test (sequential, so the probe's
//! environment hand-off cannot race the positive phase):
//!
//! 1. Positive: the real `spiral-renderer` is spawned by the
//!    host under its confinement profile and completes a
//!    loopback navigation — fetched through the browser's socket
//!    broker, since its profile denies network — and persists its
//!    HSTS store into the host's profile directory (the only
//!    writable root besides its scratch). This phase passes
//!    only if the confined spawn actually works end to end on
//!    this platform (macOS Seatbelt, Linux
//!    Landlock/seccomp, or Windows AppContainer via the
//!    winlaunch supervisor).
//! 2. Negative: the host spawns `spiral-confined-probe`
//!    instead — a program that ignores the renderer arguments,
//!    runs filesystem/network/exec probes, writes a report
//!    into its scratch directory, and exits. The host's
//!    handshake with it necessarily times out; the report is
//!    then asserted line by line: writes inside the scratch
//!    root succeed, and writes outside every granted root, exec
//!    of another program, and the probe's own TCP connect fail.
//!    Since M3-34 (ADR 0039) the renderer has no network path of
//!    its own: phase 1's page load succeeded through the
//!    browser's socket broker, and this phase proves a direct
//!    connect from the same profile is refused — so the broker
//!    is the only way out. Reads outside the
//!    granted roots fail on macOS and Linux; on Windows the
//!    AppContainer grants only writes, and world-readable
//!    files stay readable (ADR 0028), so no read assertion is
//!    made there.

#![cfg(any(unix, windows))]

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::time::Duration;

use spiral_browser::{EnsureOutcome, RendererHost};
use spiral_core::{IPCMessage, RendererToBrowser, TabId};

const FIXTURE_HTML: &str = "<html><head><title>Confined Fixture</title></head>\
    <body style=\"background-color: #3366cc\"><h1>Hi</h1></body></html>";

/// A one-page loopback HTTP server on an ephemeral port.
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

struct TempRoot {
    dir: PathBuf,
}

impl TempRoot {
    fn new(label: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("spiral-m3-08-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self { dir }
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Find the probe report under any host-created scratch
/// directory in the host's runtime directory (fresh per test, so
/// no stale reports can match).
fn find_probe_report(runtime: &Path) -> Option<String> {
    let entries = std::fs::read_dir(runtime).ok()?;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with("renderer-scratch-") {
            if let Ok(report) = std::fs::read_to_string(entry.path().join("probe-report.txt")) {
                return Some(report);
            }
        }
    }
    None
}

#[tokio::test]
async fn renderer_host_spawns_confined() {
    // Phase 1: the real renderer, confined, navigates.
    let runtime = TempRoot::new("runtime");
    let profile = TempRoot::new("profile");
    let server = FixtureServer::start();
    let program = env!("CARGO_BIN_EXE_spiral-renderer");
    let mut host =
        RendererHost::new(program, &runtime.dir, Vec::new(), Some(profile.dir.clone())).unwrap();

    let tab = TabId(1);
    let url = server.url("/confined");
    let outcome = host.ensure_renderer(tab, &url, (1024.0, 768.0)).await;
    let outcome = outcome.expect("confined renderer spawn + handshake must succeed");
    assert!(matches!(
        outcome,
        EnsureOutcome::Spawned { ref site, tab_id } if site == &server.site() && tab_id == tab
    ));

    // Drain until the rendered frame arrives (RendererReady
    // precedes it; NavigateComplete follows).
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    let mut saw_frame = false;
    while !saw_frame && std::time::Instant::now() < deadline {
        let msg = tokio::time::timeout(Duration::from_secs(20), host.next_message(&server.site()))
            .await
            .expect("timed out waiting for confined renderer frame")
            .expect("renderer channel closed");
        if let IPCMessage::RendererToBrowser(RendererToBrowser::Frame { title, rgba, .. }) = msg {
            assert_eq!(title, "Confined Fixture");
            assert!(
                !rgba.is_empty(),
                "confined renderer returned an empty frame"
            );
            saw_frame = true;
        }
    }
    assert!(saw_frame, "confined renderer never produced a frame");
    host.shutdown().await;

    // The renderer's HSTS persistence ran inside the profile
    // (its second writable root): the store file exists.
    assert!(
        profile.dir.join("hsts.txt").is_file(),
        "confined renderer did not persist its HSTS store into the profile directory"
    );

    // Phase 2: the probe program, spawned by the host under
    // the same profile, is refused the operations the
    // profile forbids.
    let runtime2 = TempRoot::new("runtime2");
    let outside = TempRoot::new("outside");
    std::fs::write(outside.dir.join("secret.txt"), "secret-data").unwrap();
    let snapshot_root = TempRoot::new("storage-root");
    let snapshot_path = snapshot_root.dir.join("storage.postcard");
    let snapshot_bytes =
        spiral_storage::StorageEngine::new(spiral_storage::ProfileMode::Persistent)
            .snapshot()
            .expect("persistent storage snapshot");
    std::fs::write(&snapshot_path, &snapshot_bytes).unwrap();
    let renderer_dir = snapshot_root.dir.join("renderer");
    let listener = TcpListener::bind("127.0.0.1:0").expect("probe tcp listener");
    let tcp_port = listener.local_addr().unwrap().port();

    // The host's first spawn in a fresh host uses counter 1,
    // so the scratch path is deterministic (the probe cannot
    // list the runtime directory under its profile to find
    // it). It lives under the host's runtime directory on every
    // platform.
    let scratch_dir = runtime2.dir.join("renderer-scratch-1");
    std::env::set_var("SPIRAL_M3_08_RUNTIME_DIR", &runtime2.dir);
    std::env::set_var("SPIRAL_M3_08_SCRATCH_DIR", &scratch_dir);
    std::env::set_var("SPIRAL_M3_08_OUTSIDE_DIR", &outside.dir);
    std::env::set_var("SPIRAL_M3_08_SECRET", outside.dir.join("secret.txt"));
    std::env::set_var("SPIRAL_M3_08_TCP_PORT", tcp_port.to_string());
    std::env::set_var("SPIRAL_M3_08_SNAPSHOT", &snapshot_path);

    let probe_program = env!("CARGO_BIN_EXE_spiral-confined-probe");
    let mut host =
        RendererHost::new(probe_program, &runtime2.dir, Vec::new(), Some(renderer_dir)).unwrap();
    host.set_storage_profile_root(Some(snapshot_root.dir.clone()));
    let probe_url = format!("http://127.0.0.1:{tcp_port}/probe");
    let outcome = host
        .ensure_renderer(TabId(9), &probe_url, (800.0, 600.0))
        .await;
    // The probe never speaks the renderer handshake, so the
    // spawn must fail (timeout) — the confinement evidence is
    // in the report it wrote before exiting.
    assert!(
        outcome.is_err(),
        "probe spawn must fail its handshake, got {outcome:?}"
    );
    host.shutdown().await;

    std::env::remove_var("SPIRAL_M3_08_RUNTIME_DIR");
    std::env::remove_var("SPIRAL_M3_08_SCRATCH_DIR");
    std::env::remove_var("SPIRAL_M3_08_OUTSIDE_DIR");
    std::env::remove_var("SPIRAL_M3_08_SECRET");
    std::env::remove_var("SPIRAL_M3_08_TCP_PORT");
    std::env::remove_var("SPIRAL_M3_08_SNAPSHOT");
    drop(listener);

    let report = std::fs::read_to_string(scratch_dir.join("probe-report.txt"))
        .ok()
        .or_else(|| find_probe_report(&runtime2.dir))
        .expect("confined probe wrote no report");
    let line = |prefix: &str| {
        report
            .lines()
            .find(|l| l.starts_with(prefix))
            .unwrap_or_else(|| panic!("probe report missing {prefix:?}:\n{report}"))
            .to_string()
    };
    assert_eq!(line("WRITE_IN:"), "WRITE_IN:OK", "report:\n{report}");
    assert!(
        line("WRITE_OUT:").starts_with("WRITE_OUT:ERR"),
        "confined probe wrote outside its roots:\n{report}"
    );
    assert!(
        !outside.dir.join("evil.txt").exists(),
        "confined probe's outside write landed on disk"
    );
    assert!(
        line("EXEC:").starts_with("EXEC:ERR"),
        "confined probe executed another program:\n{report}"
    );
    assert!(
        line("TCP_CONNECT:").starts_with("TCP_CONNECT:ERR"),
        "the renderer profile must deny the probe's own connect (the broker is the only path):\n{report}"
    );
    assert!(
        line("SNAPSHOT_WRITE:").starts_with("SNAPSHOT_WRITE:ERR"),
        "confined probe replaced the browser-only storage snapshot:\n{report}"
    );
    #[cfg(unix)]
    assert!(
        line("SNAPSHOT_READ:").starts_with("SNAPSHOT_READ:ERR"),
        "confined probe read the browser-only storage snapshot:\n{report}"
    );
    assert_eq!(
        std::fs::read(&snapshot_path).unwrap(),
        snapshot_bytes,
        "the browser-only storage snapshot changed after the confined spawn"
    );
    #[cfg(unix)]
    assert!(
        line("READ_OUT:").starts_with("READ_OUT:ERR"),
        "confined probe read outside its roots:\n{report}"
    );
    // Windows: no read assertion — AppContainer grants writes
    // only; world-readable files remain readable (ADR 0028).
    let _ = line("TCP_BIND:"); // informational, platform-dependent
}
