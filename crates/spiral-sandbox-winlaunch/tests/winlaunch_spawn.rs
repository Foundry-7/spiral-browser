//! Integration: `spawn_confined` on Windows really confines.
//!
//! The confined program is the sibling `spiral-sandbox-probe`
//! binary, spawned through `spiral-sandbox`'s `spawn_confined`
//! (which drives the `spiral-sandbox-winlaunch` supervisor this
//! package also builds — ADR 0028). These mirror the macOS
//! `spawn.rs` tests: a confined child writes inside its scratch
//! root but not outside, cannot reach a loopback listener (with
//! an unsandboxed control proving the probe), cannot exec other
//! programs when the profile forbids children, and really is an
//! AppContainer process.

#![cfg(windows)]

use std::net::TcpListener;
use std::path::PathBuf;
use std::process::{Command, ExitStatus};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, Once};

use spiral_sandbox::confinement::spawn::spawn_confined;
use spiral_sandbox::confinement::ConfinementProfile;

static INIT: Once = Once::new();
static COUNTER: AtomicU64 = AtomicU64::new(0);

fn init() {
    INIT.call_once(|| {
        std::env::set_var(
            "SPIRAL_SANDBOX_WINLAUNCH",
            env!("CARGO_BIN_EXE_spiral-sandbox-winlaunch"),
        );
        // Helper trace (`grant_acl start`, setup stages) goes to
        // the helper's stderr, which `spawn_confined` forwards
        // after readiness and surfaces on failure. On CI this is
        // the only record of where a hung spawn stopped (M3-15).
        std::env::set_var("SPIRAL_WINLAUNCH_DEBUG", "1");
    });
}

/// Serialise confined spawns across the tests in this binary.
///
/// Every spawn carries a fresh AppContainer SID, so the
/// already-granted ACL fast path never hits and each spawn
/// rewrites DACLs on shared ancestors (Temp chain, workspace
/// chain). Four helpers doing that at once contend on the same
/// security descriptors; on `windows-latest` that wedged every
/// spawn past the 120s ready deadline (M3-15). One spawn at a
/// time removes the contention without touching the applicator.
static SPAWN_LOCK: Mutex<()> = Mutex::new(());

fn probe_path() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_spiral-sandbox-probe"))
}

struct Scratch {
    root: PathBuf,
    inside: PathBuf,
    outside: PathBuf,
}

impl Scratch {
    fn new(label: &str) -> Self {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let root = std::env::temp_dir().join(format!(
            "spiral-winlaunch-test-{}-{label}-{n}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let inside = root.join("inside");
        let outside = root.join("outside");
        std::fs::create_dir_all(&inside).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        Self {
            root,
            inside,
            outside,
        }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// Profile for the write/network probes: children allowed (so a
/// probe failure is the denial under test, not the job process
/// limit), writable root = inside, network denied (the default).
fn probe_profile(scratch: &Scratch) -> ConfinementProfile {
    ConfinementProfile::new()
        .with_readable_dir(&scratch.inside)
        .with_readable_dir(&scratch.outside)
        .with_writable_dir(&scratch.inside)
        .with_program(probe_path())
        .with_child_processes_allowed(true)
}

fn run_probe(profile: &ConfinementProfile, args: &[&str]) -> ExitStatus {
    let _spawn_guard = SPAWN_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    init();
    let probe = probe_path();
    let probe_str = probe.to_string_lossy().into_owned();
    let mut child = spawn_confined(profile, &probe_str, args)
        .unwrap_or_else(|e| panic!("spawn_confined({args:?}) failed: {e:?}"));
    child.wait().unwrap()
}

#[test]
fn confined_child_writes_inside_but_not_outside() {
    let scratch = Scratch::new("writes");
    let profile = probe_profile(&scratch);

    let ok_file = scratch.inside.join("ok.txt");
    let status = run_probe(&profile, &["write", ok_file.to_string_lossy().as_ref()]);
    assert!(status.success(), "inside write failed: {status:?}");
    assert!(ok_file.exists());

    let evil_file = scratch.outside.join("evil.txt");
    let status = run_probe(&profile, &["write", evil_file.to_string_lossy().as_ref()]);
    assert!(!status.success(), "outside write must be blocked");
    assert!(!evil_file.exists(), "confined child wrote outside its root");
}

#[test]
fn confined_child_cannot_reach_loopback() {
    let scratch = Scratch::new("network");
    let profile = probe_profile(&scratch);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port().to_string();
    let probe = probe_path();

    // Control: unsandboxed, the same probe connects.
    let control = Command::new(&probe)
        .args(["connect", "127.0.0.1", &port])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .unwrap();
    assert!(control.success(), "unsandboxed control connect failed");
    assert!(
        listener.accept().is_ok(),
        "unsandboxed control never connected"
    );

    let status = run_probe(&profile, &["connect", "127.0.0.1", &port]);
    assert!(!status.success(), "confined child reached loopback");
    assert!(
        listener.accept().is_err(),
        "confined child connected despite the network deny"
    );
}

#[test]
fn confined_child_cannot_exec_when_forbidden() {
    let scratch = Scratch::new("exec");
    // Renderer preset: no child processes (Job ACTIVE_PROCESS=1).
    let profile = ConfinementProfile::renderer(&scratch.inside, probe_path());
    let probe_str = probe_path().to_string_lossy().into_owned();

    let status = run_probe(&profile, &["exec-child", &probe_str, "echo", "child"]);
    assert!(!status.success(), "confined child executed a child");

    // The confined program itself still runs.
    let status = run_probe(&profile, &["echo", "builtin-ok"]);
    assert!(status.success(), "confined probe echo failed: {status:?}");
}

#[test]
fn confined_child_is_really_an_appcontainer() {
    let scratch = Scratch::new("token");
    let profile = probe_profile(&scratch);
    let status = run_probe(&profile, &["token-check"]);
    assert!(
        status.success(),
        "confined child is not an AppContainer process (token-check exit {status:?})"
    );

    // Control: unsandboxed the same check fails, so the pass above
    // is the applicator's doing, not a probe quirk.
    let control = Command::new(probe_path())
        .arg("token-check")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .unwrap();
    assert!(
        !control.success(),
        "unsandboxed control unexpectedly an AppContainer"
    );
}
