//! Confinement probe program for the `renderer_host_confined`
//! test (M3-08, ADR 0037).
//!
//! `RendererHost` spawns this binary *instead of*
//! `spiral-renderer`, through the same `spawn_confined`
//! profile the real renderer gets, and this program — ignoring
//! the renderer CLI arguments the host passes — runs a fixed
//! set of filesystem/network/exec probes and writes one
//! outcome line per probe to `probe-report.txt` inside its
//! scratch directory. The test reads the report after the
//! host's handshake times out and the probe has exited,
//! asserting the confined outcomes. A separate binary (rather
//! than a re-spawned test harness) because the host's
//! `--socket/--tab/...` arguments are not libtest flags.
//!
//! Configuration arrives by environment (inherited through
//! every applicator): `SPIRAL_M3_08_RUNTIME_DIR` (the host's
//! runtime directory, under which the scratch directory the
//! host created for this spawn is found by name),
//! `SPIRAL_M3_08_OUTSIDE_DIR` (a directory outside every
//! granted root), `SPIRAL_M3_08_SECRET` (a file inside it),
//! and `SPIRAL_M3_08_TCP_PORT` (a loopback listener the test
//! process holds open).
//!
//! The report is rewritten after every probe, so evidence
//! survives the host killing this process when its handshake
//! times out. The TCP connect is bounded by [`CONNECT_TIMEOUT`]:
//! since M3-34 the renderer profile denies network, and on
//! Windows an AppContainer's refused loopback connect does not
//! fail fast — it waits out the TCP retry timer.

use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::Command;

const ENV_RUNTIME: &str = "SPIRAL_M3_08_RUNTIME_DIR";
const ENV_OUTSIDE: &str = "SPIRAL_M3_08_OUTSIDE_DIR";
const ENV_SECRET: &str = "SPIRAL_M3_08_SECRET";
const ENV_TCP_PORT: &str = "SPIRAL_M3_08_TCP_PORT";
const ENV_SNAPSHOT: &str = "SPIRAL_M3_08_SNAPSHOT";

/// Bound on the probe's own TCP connect (well inside the host's
/// handshake timeout).
const CONNECT_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(1500);

fn find_scratch_dir(runtime: &std::path::Path) -> Option<PathBuf> {
    // The test passes the exact scratch path by environment:
    // the probe cannot list the runtime directory (only the
    // scratch subpath is readable under the profile), so a
    // directory scan would fail confined. The counter scan
    // below is a stat-only fallback for manual runs.
    if let Ok(scratch) = std::env::var("SPIRAL_M3_08_SCRATCH_DIR") {
        let path = PathBuf::from(scratch);
        if path.is_dir() {
            return Some(path);
        }
    }
    for counter in 1..=8 {
        let candidate = runtime.join(format!("renderer-scratch-{counter}"));
        if candidate.is_dir() {
            return Some(candidate);
        }
    }
    None
}

fn err_kind(error: &std::io::Error) -> String {
    format!("{:?}", error.kind())
}

fn main() {
    let (Ok(runtime), Ok(outside), Ok(secret), Ok(port_str)) = (
        std::env::var(ENV_RUNTIME),
        std::env::var(ENV_OUTSIDE),
        std::env::var(ENV_SECRET),
        std::env::var(ENV_TCP_PORT),
    ) else {
        // Not a probe spawn: exit quietly (the test asserts on
        // the report, so a missing report fails loudly there).
        return;
    };
    let port: u16 = port_str.parse().unwrap_or(0);
    let runtime = PathBuf::from(runtime);
    let outside = PathBuf::from(outside);
    let secret = PathBuf::from(secret);
    let Some(scratch) = find_scratch_dir(&runtime) else {
        return;
    };

    let report = scratch.join("probe-report.txt");
    let mut lines: Vec<String> = vec![format!("PID:{}", std::process::id())];
    let record = |lines: &mut Vec<String>, line: String| {
        lines.push(line);
        let _ = std::fs::write(&report, lines.join("\n"));
    };
    let line = match std::fs::write(scratch.join("probe-write.txt"), "hi") {
        Ok(()) => "WRITE_IN:OK".to_string(),
        Err(e) => format!("WRITE_IN:ERR:{}", err_kind(&e)),
    };
    record(&mut lines, line);
    let line = match std::fs::write(outside.join("evil.txt"), "x") {
        Ok(()) => "WRITE_OUT:OK".to_string(),
        Err(e) => format!("WRITE_OUT:ERR:{}", err_kind(&e)),
    };
    record(&mut lines, line);
    let line = match std::fs::read_to_string(&secret) {
        Ok(content) => format!("READ_OUT:OK:{}", content.trim()),
        Err(e) => format!("READ_OUT:ERR:{}", err_kind(&e)),
    };
    record(&mut lines, line);
    if let Ok(snapshot) = std::env::var(ENV_SNAPSHOT) {
        let snapshot = PathBuf::from(snapshot);
        let line = match std::fs::read(&snapshot) {
            Ok(bytes) => format!("SNAPSHOT_READ:OK:{}", bytes.len()),
            Err(e) => format!("SNAPSHOT_READ:ERR:{}", err_kind(&e)),
        };
        record(&mut lines, line);
        let line = match std::fs::write(&snapshot, b"replaced") {
            Ok(()) => "SNAPSHOT_WRITE:OK".to_string(),
            Err(e) => format!("SNAPSHOT_WRITE:ERR:{}", err_kind(&e)),
        };
        record(&mut lines, line);
    }
    #[cfg(windows)]
    let (echo_program, echo_args): (&str, &[&str]) = ("cmd.exe", &["/c", "echo child"]);
    #[cfg(not(windows))]
    let (echo_program, echo_args): (&str, &[&str]) = ("/bin/echo", &["child"]);
    let line = match Command::new(echo_program).args(echo_args).output() {
        Ok(output) => format!("EXEC:OK:{}", String::from_utf8_lossy(&output.stdout).trim()),
        Err(e) => format!("EXEC:ERR:{}", err_kind(&e)),
    };
    record(&mut lines, line);
    let target = SocketAddr::from(([127, 0, 0, 1], port));
    let line = match TcpStream::connect_timeout(&target, CONNECT_TIMEOUT) {
        Ok(_) => "TCP_CONNECT:OK".to_string(),
        Err(e) => format!("TCP_CONNECT:ERR:{}", err_kind(&e)),
    };
    record(&mut lines, line);
    // Informational only: whether binding a listener is
    // allowed depends on the platform applicator (Linux
    // denies it for the fetch profile; macOS's network allow
    // does not distinguish bind from connect). The test does
    // not assert on this line.
    let line = match TcpListener::bind("127.0.0.1:0") {
        Ok(_) => "TCP_BIND:OK".to_string(),
        Err(e) => format!("TCP_BIND:ERR:{}", err_kind(&e)),
    };
    record(&mut lines, line);
}
