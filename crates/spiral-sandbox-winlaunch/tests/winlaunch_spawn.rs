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
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, Once};

use spiral_sandbox::confinement::spawn::{spawn_confined, spawn_confined_child};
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

/// Removes the throwaway full-access-list probe copy (M3-48 fix
/// round 4) when the test ends, panic included. The copy lives
/// beside the probe binary rather than under a `Scratch` root,
/// so it needs its own guard.
struct ProbeCopy(PathBuf);

impl Drop for ProbeCopy {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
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
    let probe = probe_path();
    let probe_str = probe.to_string_lossy().into_owned();
    spawn_and_wait(profile, &probe_str, args)
        .unwrap_or_else(|e| panic!("spawn_confined({args:?}) failed: {e}"))
}

/// Spawn without taking `SPAWN_LOCK`: for tests that already hold
/// it across ACL snapshots (the M3-48 cleanup tests), and for
/// the concurrent-launch test whose whole point is parallel
/// spawns under one outer guard.
fn spawn_and_wait(
    profile: &ConfinementProfile,
    program: &str,
    args: &[&str],
) -> std::io::Result<ExitStatus> {
    init();
    let mut child = spawn_confined(profile, program, args)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string()))?;
    child.wait()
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

/// Run `icacls <path> <args>`, panicking on failure.
fn icacls(path: &Path, args: &[&str]) {
    let output = Command::new("icacls")
        .arg(path)
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "icacls {args:?}: {output:?}");
}

/// The current user's SID as a string (`S-1-5-…`), for granting
/// this test process — and the helper it spawns, which runs as
/// the same user — an explicit entry by SID (M3-48 fix round 6).
/// Mirrors the probe binary's token reads: size `TokenUser`
/// first, then read the SID pointer at the head of the buffer
/// and convert it while the buffer is still alive.
fn current_user_sid() -> String {
    use windows::Win32::Foundation::{CloseHandle, LocalFree, HANDLE, HLOCAL};
    use windows::Win32::Security::{GetTokenInformation, TokenUser, PSID, TOKEN_QUERY};
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    unsafe {
        let mut token: HANDLE = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)
            .unwrap_or_else(|e| panic!("OpenProcessToken(current user): {e}"));
        let mut len: u32 = 0;
        // Sizing call: the buffer-too-small refusal is expected
        // and reports the required length through `len`.
        let _ = GetTokenInformation(token, TokenUser, None, 0, &mut len);
        assert!(len > 0, "TokenUser sizing returned no length");
        let mut buf = vec![0u8; len as usize];
        let read = GetTokenInformation(
            token,
            TokenUser,
            Some(buf.as_mut_ptr() as *mut std::ffi::c_void),
            len,
            &mut len,
        );
        let _ = CloseHandle(token);
        read.unwrap_or_else(|e| panic!("GetTokenInformation(TokenUser): {e}"));
        // TOKEN_USER's first field is the user SID_AND_ATTRIBUTES,
        // whose first field is the SID pointer into this buffer.
        let sid_ptr = *(buf.as_ptr() as *const *mut std::ffi::c_void);
        assert!(!sid_ptr.is_null(), "TokenUser carried a null SID");
        let mut pw = windows::core::PWSTR::null();
        windows::Win32::Security::Authorization::ConvertSidToStringSidW(PSID(sid_ptr), &mut pw)
            .unwrap_or_else(|e| panic!("ConvertSidToStringSidW(current user): {e}"));
        assert!(!pw.0.is_null(), "ConvertSidToStringSidW returned null");
        let mut units = Vec::new();
        let mut i = 0usize;
        while *pw.0.add(i) != 0 {
            units.push(*pw.0.add(i));
            i += 1;
        }
        let _ = LocalFree(Some(HLOCAL(pw.0 as *mut std::ffi::c_void)));
        String::from_utf16(&units).expect("current user SID string is not valid UTF-16")
    }
}

/// The access list of `path` in SDDL form, via `icacls /save`
/// (UTF-16: a name line, then the SDDL line).
fn sddl(path: &Path, scratch: &Scratch) -> String {
    let out = scratch.outside.join("acl.txt");
    icacls(path, &["/save", out.to_string_lossy().as_ref()]);
    let units: Vec<u16> = std::fs::read(&out)
        .unwrap()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes(*pair))
        .collect();
    let text = String::from_utf16(&units).unwrap();
    text.lines().nth(1).expect("SDDL line").to_string()
}

/// `sddl` reduced to its entry set: the DACL auto-inherit control
/// letters (`AI`/`AR` after `D:`) and the inherited (`ID`) ACE
/// flag are dropped. The by-name grant/revoke calls
/// (`SetNamedSecurityInfoW`) make the kernel re-derive the root's
/// DACL as auto-inherited, flipping originally explicit entries
/// to inherited ones — the same trustees, rights and inherit
/// flags, a different provenance mark. Comparing entry sets
/// still proves no launch entry remains and none was added,
/// without asserting on that representation. Object-only
/// grants preserve the control flags (see
/// `set_dacl_keeping_control`), so non-root objects keep exact
/// string comparison.
fn entry_set_sddl(sddl: &str) -> String {
    let (header, rest) = match sddl.find('(') {
        Some(i) => (&sddl[..i], &sddl[i..]),
        None => (sddl, ""),
    };
    let header = header.replace("AI", "").replace("AR", "");
    let mut out = header;
    // ACEs are parenthesised segments joined by ")(": strip the
    // ID flag from the flags field (the second `;`-field).
    let bodies: Vec<&str> = rest
        .trim_start_matches('(')
        .trim_end_matches(')')
        .split(")(")
        .collect();
    if rest.is_empty() {
        return out;
    }
    for body in bodies {
        let mut fields: Vec<String> = body.split(';').map(str::to_string).collect();
        if fields.len() > 1 {
            fields[1] = fields[1].replace("ID", "");
        }
        out.push('(');
        out.push_str(&fields.join(";"));
        out.push(')');
    }
    out
}

/// Granting traverse on an ancestor must touch that folder alone
/// (M3-35), and the grant must be gone again once the child exits
/// (M3-48). The by-name ACL API re-derives inherited entries for the
/// whole subtree, which made every launch walk Temp, the user's home
/// and the build folder. A file moved in from another folder keeps
/// that folder's inherited entries until such a walk replaces them,
/// so it shows whether one happened.
#[test]
fn ancestor_grants_do_not_walk_the_subtree() {
    let scratch = Scratch::new("no-walk");
    let donor = scratch.outside.join("donor");
    let tree = scratch.outside.join("tree");
    let writable = tree.join("writable");
    std::fs::create_dir_all(&donor).unwrap();
    std::fs::create_dir_all(&writable).unwrap();
    // BUILTIN\Guests ("BG" in SDDL), inherited by new files.
    icacls(&donor, &["/grant", "*S-1-5-32-546:(OI)(CI)(RX)"]);
    // Block inheritance on the ancestor, as a user's home does.
    icacls(&tree, &["/inheritance:d"]);
    // Moved in last: changing `tree` with icacls could refresh it.
    std::fs::write(donor.join("moved.txt"), "x").unwrap();
    let moved = tree.join("moved.txt");
    std::fs::rename(donor.join("moved.txt"), &moved).unwrap();
    let moved_before = sddl(&moved, &scratch);
    assert!(moved_before.contains(";;;BG)"), "setup: {moved_before}");
    let tree_before = sddl(&tree, &scratch);
    assert!(tree_before.starts_with("D:P"), "setup: {tree_before}");
    let writable_before = sddl(&writable, &scratch);

    let profile = ConfinementProfile::new()
        .with_readable_dir(&writable)
        .with_writable_dir(&writable)
        .with_program(probe_path())
        .with_child_processes_allowed(true);
    let ok_file = writable.join("ok.txt");
    let status = run_probe(&profile, &["write", ok_file.to_string_lossy().as_ref()]);
    assert!(status.success(), "confined write failed: {status:?}");

    assert_eq!(
        sddl(&moved, &scratch),
        moved_before,
        "a sibling was rewritten"
    );
    // M3-48: the traverse grant the launch made on the ancestor,
    // and the full grant on the writable root, were revoked when
    // the child exited — the ancestor reads exactly as it did
    // before the launch, and the root's entry set does too (its
    // by-name API re-derives the auto-inherited representation;
    // see `entry_set_sddl`). (Before M3-48 the ancestor kept its
    // grant permanently.)
    let tree_after = sddl(&tree, &scratch);
    assert_eq!(tree_after, tree_before, "ancestor grant was not revoked");
    // The writable root goes through the by-name API, which
    // re-derives it as auto-inherited: compare entry sets (see
    // `entry_set_sddl`); the ancestor above is object-only and
    // keeps exact comparison.
    assert_eq!(
        entry_set_sddl(&sddl(&writable, &scratch)),
        entry_set_sddl(&writable_before),
        "writable-root grant was not revoked"
    );
}

/// Layout for the M3-48 cleanup tests: a test-owned ancestor
/// (`tree`) with a writable root below it, so the ancestor's
/// access list can be snapshotted before and after launches.
/// The probe binary itself is the other shared object whose
/// access list used to grow by one entry per launch.
struct CleanupLayout {
    scratch: Scratch,
    tree: PathBuf,
    writable: PathBuf,
}

impl CleanupLayout {
    fn new(label: &str) -> Self {
        let scratch = Scratch::new(label);
        let tree = scratch.root.join("tree");
        let writable = tree.join("writable");
        std::fs::create_dir_all(&writable).unwrap();
        Self {
            scratch,
            tree,
            writable,
        }
    }

    fn profile(&self) -> ConfinementProfile {
        ConfinementProfile::new()
            .with_readable_dir(&self.writable)
            .with_writable_dir(&self.writable)
            .with_program(probe_path())
            .with_child_processes_allowed(true)
    }
}

fn probe_str() -> String {
    probe_path().to_string_lossy().into_owned()
}

/// Hold the spawn lock for a whole cleanup test: other tests'
/// launches grant on the shared probe binary, so ACL snapshots
/// outside the lock could catch a foreign launch mid-flight.
fn hold_spawn_lock() -> std::sync::MutexGuard<'static, ()> {
    SPAWN_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Repeated launches leave the access lists of the binary, the
/// ancestor and the writable root exactly as they were (M3-48
/// verification). Before M3-48 each launch left one more entry
/// on each of them; the lists are capped near 64 KB, so the
/// pile-up would eventually have failed the binary grant and
/// every launch with it.
#[test]
fn repeated_launches_leave_access_lists_as_they_were() {
    let _guard = hold_spawn_lock();
    init();
    let layout = CleanupLayout::new("cleanup");
    let program = probe_path();
    let tree_before = sddl(&layout.tree, &layout.scratch);
    let writable_before = sddl(&layout.writable, &layout.scratch);
    let program_before = sddl(&program, &layout.scratch);
    let profile = layout.profile();
    let probe = probe_str();

    for i in 0..3 {
        let ok_file = layout.writable.join(format!("ok-{i}.txt"));
        let status = spawn_and_wait(
            &profile,
            &probe,
            &["write", ok_file.to_string_lossy().as_ref()],
        )
        .expect("confined write launch");
        assert!(status.success(), "launch {i} write failed: {status:?}");
        assert!(ok_file.exists(), "launch {i} did not write its file");
    }

    assert_eq!(
        sddl(&layout.tree, &layout.scratch),
        tree_before,
        "ancestor access list changed across launches"
    );
    assert_eq!(
        entry_set_sddl(&sddl(&layout.writable, &layout.scratch)),
        entry_set_sddl(&writable_before),
        "writable-root access list changed across launches"
    );
    assert_eq!(
        sddl(&program, &layout.scratch),
        program_before,
        "program access list changed across launches"
    );
}

/// All files currently in the live-launch registry the helper
/// maintains under the temp directory.
fn live_registry_files() -> Vec<PathBuf> {
    let dir = std::env::temp_dir().join("spiral-winlaunch-live");
    let Ok(read) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    read.flatten().map(|entry| entry.path()).collect()
}

/// Handle to the confined child kept so the test can wait on its
/// exit as an observable condition (M3-106): killing the
/// supervisor closes its Job (kill-on-close), which terminates the
/// confined child, but that termination is independent of the
/// supervisor's own exit becoming visible. Opening the handle while
/// the child is alive pins the process object, so the wait cannot
/// be confused with a reused pid.
struct ProbeWait(Option<windows::Win32::Foundation::HANDLE>);

impl ProbeWait {
    fn open(pid: u32) -> Self {
        use windows::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE};
        match unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid) } {
            Ok(handle) => Self(Some(handle)),
            Err(e) => panic!("OpenProcess({pid}) for the sleeping probe: {e}"),
        }
    }

    fn wait_for_exit(&self) {
        use windows::Win32::Foundation::WAIT_OBJECT_0;
        use windows::Win32::System::Threading::WaitForSingleObject;
        let Some(handle) = self.0 else {
            return;
        };
        let wait = unsafe { WaitForSingleObject(handle, 10_000) };
        assert!(
            wait.0 == WAIT_OBJECT_0.0,
            "confined child did not exit within 10s of its supervisor being killed (wait {})",
            wait.0
        );
    }
}

impl Drop for ProbeWait {
    fn drop(&mut self) {
        if let Some(handle) = self.0.take() {
            unsafe {
                let _ = windows::Win32::Foundation::CloseHandle(handle);
            }
        }
    }
}

/// One killed-helper sweep scenario (M3-48, M3-106): a helper killed
/// mid-launch cannot revoke its grants or retire its profile; the next
/// launch touching the same objects must sweep both. The sleeping probe
/// keeps the confined child alive while the test kills the supervisor
/// (whose job handle then terminates the child, kill-on-close). Callers
/// hold `SPAWN_LOCK` and have run `init`.
fn killed_helper_residue_scenario(label: &str) {
    let layout = CleanupLayout::new(label);
    let program = probe_path();
    let tree_before = sddl(&layout.tree, &layout.scratch);
    let writable_before = sddl(&layout.writable, &layout.scratch);
    let program_before = sddl(&program, &layout.scratch);
    let profile = layout.profile();
    let probe = probe_str();

    // Identify this launch's registry entry files by their
    // appearance in the registry directory (M3-106): matching by
    // helper pid prefix is ambiguous under repetition because
    // Windows reuses pids and earlier tests' retained entries can
    // carry the same prefix.
    let before = live_registry_files();
    let mut confined = spawn_confined_child(&profile, &probe, &["sleep", "60000"])
        .unwrap_or_else(|e| panic!("sleeping confined spawn failed: {e:?}"));
    let probe_wait = ProbeWait::open(confined.pid);
    // Grants are in place while the child runs (the ready signal
    // that released `spawn_confined` comes after granting).
    let tree_during = sddl(&layout.tree, &layout.scratch);
    let program_during = sddl(&program, &layout.scratch);
    let registered: Vec<PathBuf> = live_registry_files()
        .into_iter()
        .filter(|path| !before.contains(path))
        .collect();
    confined.child.kill().expect("killing the supervisor");
    let _ = confined.child.wait();
    // Wait for the confined child itself to be gone before the
    // next launch sweeps (M3-106): never proceed on the assumption
    // that its job-close termination completed with the
    // supervisor's exit.
    probe_wait.wait_for_exit();

    assert!(
        !registered.is_empty(),
        "helper never registered its live entry"
    );
    assert_ne!(tree_during, tree_before, "no ancestor grant while running");
    assert_ne!(
        program_during, program_before,
        "no program grant while running"
    );
    assert_ne!(
        sddl(&program, &layout.scratch),
        program_before,
        "killed helper left no residue to sweep (test setup wrong)"
    );
    assert!(
        registered.iter().any(|path| path.exists()),
        "killed helper's entry vanished before the sweep"
    );

    let status = spawn_and_wait(&profile, &probe, &["echo", "sweep-ok"]).expect("sweep launch");
    assert!(
        status.success(),
        "launch after the sweep failed: {status:?}"
    );
    assert_eq!(
        sddl(&program, &layout.scratch),
        program_before,
        "sweep did not remove the killed helper's program grant"
    );
    assert_eq!(
        sddl(&layout.tree, &layout.scratch),
        tree_before,
        "sweep did not remove the killed helper's ancestor grant"
    );
    assert_eq!(
        entry_set_sddl(&sddl(&layout.writable, &layout.scratch)),
        entry_set_sddl(&writable_before),
        "sweep did not remove the killed helper's writable-root grant"
    );
    let leftover: Vec<PathBuf> = registered
        .into_iter()
        .filter(|path| path.exists())
        .collect();
    assert!(
        leftover.is_empty(),
        "sweep left the dead helper's registry files: {leftover:?}"
    );
}

/// A helper killed mid-launch cannot revoke its grants or retire its
/// profile; the next launch touching the same objects must sweep both.
/// This is the accept-named scenario, single-shot.
#[test]
fn killed_helper_residue_is_swept_by_the_next_launch() {
    let _guard = hold_spawn_lock();
    init();
    killed_helper_residue_scenario("killed");
}

/// Repetition measurement for M3-106: the killed-helper sweep scenario
/// repeated in one `test-windows` run, so the flake's failure rate is
/// measured over iterations instead of asserted from a single launch.
/// Each iteration uses fresh paths and a fresh helper pid; failures are
/// counted and printed to the job log, then asserted at the end.
#[test]
fn killed_helper_residue_repeats_without_flake() {
    use std::io::Write;
    const REPETITIONS: u32 = 300;
    let _guard = hold_spawn_lock();
    init();
    let mut failed: Vec<u32> = Vec::new();
    for i in 0..REPETITIONS {
        let label = format!("killed-rep-{i}");
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            killed_helper_residue_scenario(&label);
        }));
        if outcome.is_err() {
            failed.push(i);
        }
    }
    let _ = writeln!(
        std::io::stderr(),
        "M3-106 repetition: {} of {REPETITIONS} killed-helper iterations failed (failed iterations: {failed:?})",
        failed.len()
    );
    assert!(
        failed.is_empty(),
        "M3-106 repetition: {} of {REPETITIONS} killed-helper iterations failed: {failed:?}",
        failed.len()
    );
}

/// Two helpers editing the same access lists at once must not
/// lose each other's entry (M3-48): four launches in parallel
/// against one writable root and one program binary. A lost
/// grant shows up as a failed write inside the root (or a
/// refused exec); leftover or duplicated entries show up as
/// access lists that differ from their pre-launch state.
#[test]
fn concurrent_launches_keep_each_others_grants() {
    let _guard = hold_spawn_lock();
    init();
    let layout = CleanupLayout::new("concurrent");
    let program = probe_path();
    let tree_before = sddl(&layout.tree, &layout.scratch);
    let writable_before = sddl(&layout.writable, &layout.scratch);
    let program_before = sddl(&program, &layout.scratch);
    let probe = probe_str();

    let outcomes: Vec<bool> = std::thread::scope(|scope| {
        let mut handles = Vec::new();
        for i in 0..4 {
            let writable = layout.writable.clone();
            let profile = ConfinementProfile::new()
                .with_readable_dir(&writable)
                .with_writable_dir(&writable)
                .with_program(probe_path())
                .with_child_processes_allowed(true);
            let probe_ref = &probe;
            handles.push(scope.spawn(move || {
                let ok_file = writable.join(format!("parallel-{i}.txt"));
                match spawn_and_wait(
                    &profile,
                    probe_ref,
                    &["write", ok_file.to_string_lossy().as_ref()],
                ) {
                    Ok(status) => status.success() && ok_file.exists(),
                    Err(_) => false,
                }
            }));
        }
        handles
            .into_iter()
            .map(|handle| handle.join().expect("launcher thread panicked"))
            .collect()
    });
    assert!(
        outcomes.iter().all(|ok| *ok),
        "a parallel launch lost its grants: {outcomes:?}"
    );

    assert_eq!(sddl(&layout.tree, &layout.scratch), tree_before);
    // The writable root is a by-name target: compare entry sets
    // (see `entry_set_sddl`).
    assert_eq!(
        entry_set_sddl(&sddl(&layout.writable, &layout.scratch)),
        entry_set_sddl(&writable_before)
    );
    assert_eq!(sddl(&program, &layout.scratch), program_before);
}

/// A syntactically valid SID `S-1-5-<sub_auths...>` in binary
/// form (authority 5), for filling an access list with entries
/// no launch owns.
fn fake_sid(sub_auths: &[u32]) -> Vec<u8> {
    let mut sid = vec![1u8, sub_auths.len() as u8, 0, 0, 0, 0, 0, 5];
    for sub in sub_auths {
        sid.extend_from_slice(&sub.to_le_bytes());
    }
    sid
}

/// Fill `path`'s DACL with foreign ALLOW entries until not one
/// more fits under the format's 64 KB ceiling (the `AclSize`
/// field is a `u16`); returns the final DACL size in bytes.
/// Batches start at 128 entries, and halve on every refusal
/// (128, 64, …, 1): a refused batch leaves the DACL untouched,
/// so retrying smaller converges on a list with less than one
/// entry of headroom instead of stopping a batch short of the
/// ceiling — where the launch under test could still squeeze
/// its own entry in. The filler entries are deliberately the
/// smallest useful size (a one-sub-authority SID: a 20-byte ACE
/// including its header), so the headroom left when filling
/// stops is under 20 bytes — smaller than the entry a launch
/// adds for its AppContainer SID, which therefore cannot fit
/// either (M3-48 fix round 4: with five-sub-authority filler
/// entries the sub-entry headroom could still admit a launch
/// entry, and the launch under test succeeded on
/// `test-windows`).
fn fill_acl(path: &Path) -> u32 {
    use windows::core::{PCWSTR, PWSTR};
    use windows::Win32::Foundation::{LocalFree, ERROR_SUCCESS, HLOCAL};
    use windows::Win32::Security::Authorization::{
        GetNamedSecurityInfoW, SetEntriesInAclW, SetNamedSecurityInfoW, EXPLICIT_ACCESS_W,
        NO_MULTIPLE_TRUSTEE, SET_ACCESS, SE_FILE_OBJECT, TRUSTEE_IS_SID, TRUSTEE_IS_USER,
        TRUSTEE_W,
    };
    use windows::Win32::Security::{
        ACE_FLAGS, ACL, DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR,
    };

    fn wide_path(path: &Path) -> Vec<u16> {
        use std::os::windows::ffi::OsStrExt;
        path.as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }
    fn local_free(ptr: *mut std::ffi::c_void) {
        if !ptr.is_null() {
            unsafe {
                let _ = LocalFree(Some(HLOCAL(ptr)));
            }
        }
    }
    fn dacl_size(path: &Path) -> u32 {
        unsafe {
            let wide_name = wide_path(path);
            let mut sd = PSECURITY_DESCRIPTOR::default();
            let mut dacl: *mut ACL = std::ptr::null_mut();
            let err = GetNamedSecurityInfoW(
                PCWSTR(wide_name.as_ptr()),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                None,
                None,
                Some(&mut dacl),
                None,
                &mut sd,
            );
            assert_eq!(
                err,
                ERROR_SUCCESS,
                "reading DACL size of {}",
                path.display()
            );
            let size =
                *(dacl as *const u8).add(2) as u32 | ((*(dacl as *const u8).add(3) as u32) << 8);
            local_free(sd.0);
            size
        }
    }

    unsafe {
        let wide_name = wide_path(path);
        let mut added: u32 = 0;
        let mut batch: u32 = 128;
        loop {
            assert!(added < 8192, "fill loop unbounded at {added} entries");
            let sid_bufs: Vec<Vec<u8>> = (0..batch)
                .map(|i| fake_sid(&[1_000_100 + added + i]))
                .collect();
            let mut dacl_before: *mut ACL = std::ptr::null_mut();
            let mut sd = PSECURITY_DESCRIPTOR::default();
            let err = GetNamedSecurityInfoW(
                PCWSTR(wide_name.as_ptr()),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                None,
                None,
                Some(&mut dacl_before),
                None,
                &mut sd,
            );
            assert_eq!(err, ERROR_SUCCESS, "reading DACL of {}", path.display());
            let eas: Vec<EXPLICIT_ACCESS_W> = sid_bufs
                .iter()
                .map(|buf| EXPLICIT_ACCESS_W {
                    grfAccessPermissions: 0x1F01FF,
                    grfAccessMode: SET_ACCESS,
                    grfInheritance: ACE_FLAGS(0),
                    Trustee: TRUSTEE_W {
                        pMultipleTrustee: std::ptr::null_mut(),
                        MultipleTrusteeOperation: NO_MULTIPLE_TRUSTEE,
                        TrusteeForm: TRUSTEE_IS_SID,
                        TrusteeType: TRUSTEE_IS_USER,
                        ptstrName: PWSTR(buf.as_ptr() as *mut u16),
                    },
                })
                .collect();
            let mut new_dacl: *mut ACL = std::ptr::null_mut();
            let err = SetEntriesInAclW(Some(&eas), Some(dacl_before), &mut new_dacl);
            local_free(sd.0);
            if err != ERROR_SUCCESS {
                if batch == 1 {
                    break;
                }
                batch /= 2;
                continue;
            }
            let err2 = SetNamedSecurityInfoW(
                PCWSTR(wide_name.as_ptr()),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                None,
                None,
                Some(new_dacl),
                None,
            );
            local_free(new_dacl as *mut std::ffi::c_void);
            if err2 != ERROR_SUCCESS {
                if batch == 1 {
                    break;
                }
                batch /= 2;
                continue;
            }
            added += batch;
        }
    }
    dacl_size(path)
}

/// Goal 1 reproduction (M3-48): fill a throwaway copy of the
/// probe binary's access list to the 64 KB ceiling with entries
/// no launch owns, then record what a confined launch does. The
/// read+execute grant for the AppContainer SID cannot be added
/// (the list is full), and because the program grant is fatal
/// (fix round 5) the helper fails the launch closed with a
/// typed error before any process is created — never an
/// unconfined fallback. A control launch of the unfilled copy
/// proves the path itself works. The copy's inherited entries
/// are stripped before the control (`/inheritance:r`), so no
/// broad default grant (Everyone/Users-style entries an
/// AppContainer token can match) reaches it from its directory;
/// the confined child still needs the helper's explicit program
/// grant for its per-launch SID, which no other entry on the
/// copy carries. The one explicit entry the setup then adds is
/// for the current user SID alone (fix round 6, below): the
/// calling helper runs as that user and process creation opens
/// the image in the caller, and ownership by itself grants only
/// the DACL rights (`READ_CONTROL`/`WRITE_DAC`), no data or
/// execute access — stripping inheritance left the caller with
/// no such entry at all, so the control launch was refused
/// `Access is denied` at `CreateProcessAsUserW` even though the
/// helper's AppContainer grant verified on the copy and every
/// ancestor. The current user's SID is not the per-launch
/// AppContainer SID and is not present in an AppContainer token,
/// so that entry cannot rescue the confined child either; the
/// filled-copy refusal therefore cannot be rescued by an
/// inherited default or by the caller entry. (Fix round 4
/// placed the copy in the target directory claiming no default
/// grant reaches binaries there; the `test-windows` run on that
/// head still launched the filled copy, because the refused
/// program grant was then best-effort and skipped, and the copy
/// executed through the entries it inherited from that
/// directory. Both holes are closed here: the program grant is
/// fatal, and no inheriting broad grant survives on the copy.)
/// No inheriting root grant reaches the copy either. This is why
/// launches must not accumulate entries: past the ceiling,
/// confinement setup fails for a reason no caller can fix.
#[test]
fn full_access_list_fails_closed() {
    let _guard = hold_spawn_lock();
    init();
    let scratch = Scratch::new("full-acl");
    // Beside the probe binary (see the doc comment above), named
    // for this test process so a crashed earlier run's leftover
    // is the only file this name can collide with.
    let copy_dir = probe_path()
        .parent()
        .expect("probe path has a parent directory")
        .to_path_buf();
    let copy = copy_dir.join(format!(
        "spiral-winlaunch-full-acl-copy-{}.exe",
        std::process::id()
    ));
    let _copy_guard = ProbeCopy(copy.clone());
    std::fs::copy(probe_path(), &copy).unwrap();
    // Strip every inherited entry the copy took from the target
    // directory, so no broad default grant an AppContainer token
    // could execute through survives on it (fix round 5; see the
    // doc comment above). Ownership alone then gives the caller
    // only the implicit DACL rights, with no data or execute
    // access, so process creation refused the control launch at
    // `CreateProcessAsUserW` on `test-windows` even though the
    // helper's grant on the copy verified (fix round 6). Grant
    // the current user — the test process and the helper it
    // spawns — read+execute explicitly by SID: that SID is not
    // the per-launch AppContainer SID and does not appear in an
    // AppContainer token, so the confined child still needs the
    // helper's own program grant, and the filled launch below
    // still fails at that grant regardless of this entry.
    icacls(&copy, &["/inheritance:r"]);
    let owner_sid = current_user_sid();
    icacls(&copy, &["/grant", &format!("*{owner_sid}:(RX)")]);
    let copy_str = copy.to_string_lossy().into_owned();
    let profile = ConfinementProfile::new()
        .with_readable_dir(&scratch.inside)
        .with_writable_dir(&scratch.inside)
        .with_program(&copy)
        .with_child_processes_allowed(true);

    let control = spawn_and_wait(&profile, &copy_str, &["token-check"]).expect("control launch");
    assert!(
        control.success(),
        "unfilled-copy control failed: {control:?}"
    );

    let size = fill_acl(&copy);
    assert!(
        size > 65_000,
        "fill stopped short of the ceiling: {size} bytes"
    );

    let outcome = spawn_and_wait(&profile, &copy_str, &["token-check"]);
    assert!(
        outcome.is_err(),
        "launch against a full access list unexpectedly succeeded: {outcome:?}"
    );
}
