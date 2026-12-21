//! Proof that the deny-default Seatbelt renderer profile
//! (M3-25, ADR 0034) confines a real renderer-shaped program.
//!
//! The program is this test binary itself, re-spawned through
//! [`spawn_confined`] with `--exact confined_renderer_fixture_child`:
//! the child arm of the fixture test below performs the probe
//! operations (read/write inside and outside the scratch root,
//! read of `/etc/hosts`, TCP connect, unix-socket IPC connect,
//! exec of `/bin/echo`, thread spawn) using only `std`, and
//! writes one outcome line per probe to `report.txt` inside the
//! scratch root it is allowed to write. The parent test asserts
//! the confined report line by line, and first runs the same
//! child unsandboxed as a control: every probe that must fail
//! confined succeeds there, so a confined failure is the
//! profile, not a broken probe.
//!
//! macOS and Linux: the Seatbelt applicator (macOS) and the
//! Landlock/seccomp supervisor (Linux, M3-08) are the mechanisms
//! under test, with the same renderer-preset expectations on
//! both (deny-default base on macOS; on Linux the preset's
//! network deny is enforced by seccomp + Landlock TCP
//! handling, ADR 0037). On Windows this file compiles to an
//! empty test binary; Windows confinement is proven by
//! `spiral-sandbox-winlaunch`'s own spawn test and by
//! `spiral-browser`'s `renderer_host_confined`.

#![cfg(any(target_os = "macos", target_os = "linux"))]

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use spiral_sandbox::confinement::spawn::spawn_confined;
use spiral_sandbox::ConfinementProfile;

const ENV_SCRATCH: &str = "SPIRAL_M3_25_FIXTURE_SCRATCH";
const ENV_SECRET: &str = "SPIRAL_M3_25_FIXTURE_SECRET";
const ENV_SOCK: &str = "SPIRAL_M3_25_FIXTURE_SOCK";
const ENV_TCP_PORT: &str = "SPIRAL_M3_25_FIXTURE_TCP_PORT";

/// Fixture child arm, run only in the re-spawned copies of this
/// binary. In a normal parent run it is a no-op: the spawned
/// copies are recognised by the `--exact` marker our own spawn
/// arguments carry, plus the fixture environment the parent sets
/// before spawning.
#[test]
fn confined_renderer_fixture_child() {
    let args: Vec<String> = std::env::args().collect();
    let spawned = args.iter().any(|a| a == "--exact")
        && args.iter().any(|a| a == "confined_renderer_fixture_child");
    let Ok(scratch) = std::env::var(ENV_SCRATCH) else {
        return;
    };
    if !spawned {
        return;
    }
    let secret = std::env::var(ENV_SECRET).expect("fixture secret path");
    let sock = std::env::var(ENV_SOCK).expect("fixture socket path");
    let tcp_port: u16 = std::env::var(ENV_TCP_PORT)
        .expect("fixture tcp port")
        .parse()
        .expect("fixture tcp port is numeric");
    let scratch = PathBuf::from(scratch);
    let secret = PathBuf::from(secret);
    let outside_dir = secret.parent().expect("secret has a parent").to_path_buf();

    let mut lines: Vec<String> = Vec::new();
    let thread = std::thread::spawn(|| 40 + 2);
    match thread.join() {
        Ok(value) => lines.push(format!("THREAD:{value}")),
        Err(_) => lines.push("THREAD:ERR".to_string()),
    }
    match std::fs::write(scratch.join("w.txt"), "hi") {
        Ok(()) => lines.push("WRITE_IN:OK".to_string()),
        Err(e) => lines.push(format!("WRITE_IN:ERR:{:?}", e.kind())),
    }
    match std::fs::read_to_string(scratch.join("in.txt")) {
        Ok(content) => lines.push(format!("READ_IN:OK:{}", content.trim())),
        Err(e) => lines.push(format!("READ_IN:ERR:{:?}", e.kind())),
    }
    match std::fs::read_to_string(&secret) {
        Ok(content) => lines.push(format!("READ_OUT:OK:{}", content.trim())),
        Err(e) => lines.push(format!("READ_OUT:ERR:{:?}", e.kind())),
    }
    match std::fs::read_to_string("/etc/hosts") {
        Ok(_) => lines.push("READ_HOSTS:OK".to_string()),
        Err(e) => lines.push(format!("READ_HOSTS:ERR:{:?}", e.kind())),
    }
    match std::fs::write(outside_dir.join("evil.txt"), "x") {
        Ok(()) => lines.push("WRITE_OUT:OK".to_string()),
        Err(e) => lines.push(format!("WRITE_OUT:ERR:{:?}", e.kind())),
    }
    match TcpStream::connect(("127.0.0.1", tcp_port)) {
        Ok(_) => lines.push("TCP:OK".to_string()),
        Err(e) => lines.push(format!("TCP:ERR:{:?}", e.kind())),
    }
    match UnixStream::connect(&sock) {
        Ok(mut stream) => {
            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
            let _ = stream.write_all(b"ping\n");
            let mut buf = [0u8; 64];
            match stream.read(&mut buf) {
                Ok(n) => lines.push(format!(
                    "IPC:OK:{}",
                    String::from_utf8_lossy(&buf[..n]).trim()
                )),
                Err(e) => lines.push(format!("IPC:READERR:{:?}", e.kind())),
            }
        }
        Err(e) => lines.push(format!("IPC:ERR:{:?}", e.kind())),
    }
    // Fork+exec of another program: must fail confined (no
    // `process-fork`/`process-exec` allow for it), and succeeds
    // in the unsandboxed control.
    match Command::new("/bin/echo").arg("child").output() {
        Ok(output) => lines.push(format!(
            "EXEC:OK:{}",
            String::from_utf8_lossy(&output.stdout).trim()
        )),
        Err(e) => lines.push(format!("EXEC:ERR:{:?}", e.kind())),
    }

    std::fs::write(scratch.join("report.txt"), lines.join("\n"))
        .expect("fixture child writes its report inside the allowed scratch root");
}

struct Layout {
    root: PathBuf,
    inside: PathBuf,
    outside: PathBuf,
}

impl Layout {
    fn new(label: &str, inside_name: &str, outside_name: &str) -> Self {
        let root = std::env::temp_dir().join(format!(
            "spiral-confined-renderer-{label}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let inside = root.join(inside_name);
        let outside = root.join(outside_name);
        std::fs::create_dir_all(&inside).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(inside.join("in.txt"), "inside-data").unwrap();
        std::fs::write(outside.join("secret.txt"), "secret-data").unwrap();
        Self {
            root,
            inside,
            outside,
        }
    }

    fn secret(&self) -> PathBuf {
        self.outside.join("secret.txt")
    }

    fn report(&self) -> String {
        std::fs::read_to_string(self.inside.join("report.txt"))
            .unwrap_or_else(|e| panic!("no fixture report in {}: {e}", self.inside.display()))
    }
}

impl Drop for Layout {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn set_fixture_env(layout: &Layout, sock: &Path, tcp_port: u16) {
    std::env::set_var(ENV_SCRATCH, &layout.inside);
    std::env::set_var(ENV_SECRET, layout.secret());
    std::env::set_var(ENV_SOCK, sock);
    std::env::set_var(ENV_TCP_PORT, tcp_port.to_string());
}

/// Run the fixture child with the given layout's environment.
/// `confined` selects the `spawn_confined` path (the renderer
/// preset profile) over a plain unsandboxed spawn.
fn run_fixture_child(
    layout: &Layout,
    sock: &Path,
    tcp_port: u16,
    confined: bool,
) -> std::process::ExitStatus {
    set_fixture_env(layout, sock, tcp_port);
    let exe = std::env::current_exe().unwrap();
    let args = [
        "--exact",
        "confined_renderer_fixture_child",
        "--nocapture",
        "--test-threads=1",
    ];
    if confined {
        let profile = ConfinementProfile::renderer(&layout.inside, &exe).with_ipc_socket(sock);
        let mut child = spawn_confined(&profile, &exe.to_string_lossy(), &args)
            .expect("spawn_confined launches the fixture child");
        child.wait().expect("fixture child exits")
    } else {
        Command::new(&exe)
            .args(args)
            .status()
            .expect("unsandboxed control child launches")
    }
}

fn assert_report_has(report: &str, expected: &[&str], context: &str) {
    for line in expected {
        assert!(
            report.lines().any(|l| l == *line),
            "{context}: report missing {line:?}:\n{report}"
        );
    }
}

#[test]
fn renderer_runs_under_deny_default_profile() {
    let confined = Layout::new("confined", "in", "out");
    let control = Layout::new("control", "ctrl-in", "ctrl-out");
    let sock = confined.root.join("ipc.sock");

    // IPC server: two sequential ping/pong exchanges (control,
    // then confined), nonblocking accept with a deadline so a
    // broken profile fails the asserts below instead of hanging.
    let handled = Arc::new(AtomicUsize::new(0));
    let server_handled = Arc::clone(&handled);
    let server_sock = sock.clone();
    let server = std::thread::spawn(move || {
        let listener = UnixListener::bind(&server_sock).unwrap();
        listener.set_nonblocking(true).unwrap();
        let deadline = Instant::now() + Duration::from_secs(30);
        while server_handled.load(Ordering::SeqCst) < 2 && Instant::now() < deadline {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let mut buf = [0u8; 64];
                    let _ = stream.read(&mut buf);
                    let _ = stream.write_all(b"pong\n");
                    let _ = stream.flush();
                    server_handled.fetch_add(1, Ordering::SeqCst);
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
    });

    let tcp_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let tcp_port = tcp_listener.local_addr().unwrap().port();

    // Control: the same child unsandboxed. Every probe succeeds,
    // proving the probes themselves work on this machine.
    let status = run_fixture_child(&control, &sock, tcp_port, false);
    assert!(status.success(), "control child failed: {status:?}");
    assert_report_has(
        &control.report(),
        &[
            "THREAD:42",
            "WRITE_IN:OK",
            "READ_IN:OK:inside-data",
            "READ_OUT:OK:secret-data",
            "READ_HOSTS:OK",
            "WRITE_OUT:OK",
            "TCP:OK",
            "IPC:OK:pong",
            "EXEC:OK:child",
        ],
        "unsandboxed control",
    );
    assert!(
        control.outside.join("evil.txt").exists(),
        "control child should have written outside its scratch"
    );
    // Drain the control's TCP connection from the backlog.
    tcp_listener.set_nonblocking(true).unwrap();
    assert!(
        tcp_listener.accept().is_ok(),
        "control child never connected over TCP"
    );

    // Confined: the deny-default renderer preset. Allowed work
    // (thread, scratch read/write, the IPC socket) succeeds;
    // everything outside the profile fails EPERM.
    let status = run_fixture_child(&confined, &sock, tcp_port, true);
    assert!(
        status.success(),
        "confined fixture child harness failed (profile forbade startup?): {status:?}"
    );
    let report = confined.report();
    assert_report_has(
        &report,
        &[
            "THREAD:42",
            "WRITE_IN:OK",
            "READ_IN:OK:inside-data",
            "READ_OUT:ERR:PermissionDenied",
            "READ_HOSTS:ERR:PermissionDenied",
            "WRITE_OUT:ERR:PermissionDenied",
            "TCP:ERR:PermissionDenied",
            "EXEC:ERR:PermissionDenied",
            "IPC:OK:pong",
        ],
        "confined renderer",
    );
    assert!(
        !confined.outside.join("evil.txt").exists(),
        "confined child wrote outside its scratch root"
    );
    assert!(
        tcp_listener.accept().is_err(),
        "confined child connected over TCP despite the deny-default profile"
    );

    server.join().expect("ipc server thread finishes");
    assert_eq!(
        handled.load(Ordering::SeqCst),
        2,
        "ipc server handled control + confined connects"
    );
}
