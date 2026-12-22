//! Fail-closed confined spawning.
//!
//! Provenance (ADR-0009): ported from Miton
//! `apps/desktop/src-tauri/src/shell_confinement/` spawn-time
//! confinement (owner grant — `docs/decisions/0009-miton-salvage.md`),
//! recast for Spiral's renderer processes.
//!
//! [`spawn_confined`] is the only way this crate starts a confined
//! process. On macOS it wraps the program in
//! `/usr/bin/sandbox-exec` with the rendered Seatbelt profile —
//! the kernel enforces the profile for the child's whole life,
//! which the tests below prove by running a real shell that fails
//! to write outside its scratch root and fails to reach the
//! network while succeeding at both inside the profile. The
//! renderer preset's deny-default base (M3-25, ADR 0034) flows
//! through the same applicator unchanged; its proof is
//! `tests/confined_renderer.rs`, since the shell-helper tests
//! below exercise the allow-default form.
//!
//! On Windows the applicator is the `spiral-sandbox-winlaunch`
//! helper crate (ADR 0028): the single designated holder of Win32
//! FFI in this workspace. `spawn_confined` spawns it as a
//! supervisor (the `sandbox-exec` shape); the helper creates the
//! child suspended under a Job Object + AppContainer token
//! (see [`super::windows`]), signals readiness through a ready
//! file, and only then resumes it. Any applicator failure —
//! helper missing, token/job creation refused, timeout — is a
//! typed error here and the child is killed, never left running
//! unconfined.
//!
//! On Linux the applicator is the `spiral-sandbox-linuxlaunch`
//! supervisor binary in this package (M3-08, ADR 0037), the
//! same supervise-then-exec shape: `spawn_confined` spawns it
//! with the profile as CLI flags; it restricts itself with
//! Landlock (see [`super::linux`]) and a seccomp filter, signals
//! readiness through a ready file inside the profile's first
//! writable root, and execs the confined program — so the
//! returned `Child` is the confined program itself. A missing
//! helper, a kernel without Landlock, or any applicator failure
//! is a typed error here and nothing is execed — fail-closed,
//! never log-and-continue. The old `Sandbox::init` placeholder,
//! which set `active = true` after logging the platform name,
//! is deleted: nothing in this crate claims a confinement it
//! did not install. Platforms with no applicator (neither
//! macOS, Windows, nor Linux) still refuse to spawn.

use std::process::Child;
#[cfg(any(target_os = "macos", windows, target_os = "linux"))]
use std::process::Command;

/// Process-wide spawn sequence: ready-file names, AppContainer
/// profile names and (in `spiral-browser`) pipe names must be unique
/// per spawn within a process, including concurrent spawns on
/// sibling threads that share a clock tick.
#[cfg(any(windows, target_os = "linux"))]
static SPAWN_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

use spiral_core::{Error, Result};

#[cfg(target_os = "macos")]
use super::seatbelt;
#[cfg(windows)]
use super::windows as windows_spec;
use super::ConfinementProfile;

/// Spawn `program` with `args` under `profile`'s confinement.
///
/// The profile is validated and rendered before anything is
/// spawned; any refusal is an error and no process is started.
///
/// # Errors
///
/// - [`Error::Sandbox`] when the profile is invalid or
///   unrenderable, when the platform applicator is unavailable,
///   or when the confined spawn itself fails.
pub fn spawn_confined(profile: &ConfinementProfile, program: &str, args: &[&str]) -> Result<Child> {
    spawn_confined_child(profile, program, args).map(|confined| confined.child)
}

/// A confined spawn plus the process id of the **confined program**
/// itself.
///
/// On macOS (`sandbox-exec`) and Linux (linuxlaunch) the supervisor
/// execs the program in place, so the id is the child's own. On
/// Windows the child is the winlaunch supervisor and the program is
/// a separate process whose id winlaunch reports in its ready file
/// (`OK <pid>`). Callers that must address the confined process —
/// the socket broker duplicating sockets into it (ADR 0039) — use
/// this id, never one the confined process claims for itself.
#[derive(Debug)]
pub struct ConfinedChild {
    /// The spawned process (the supervisor on Windows).
    pub child: Child,
    /// Process id of the confined program.
    pub pid: u32,
}

/// [`spawn_confined`], also reporting the confined program's
/// process id (see [`ConfinedChild`]).
///
/// # Errors
///
/// As [`spawn_confined`]; on Windows also when the supervisor's
/// ready report carries no valid process id.
pub fn spawn_confined_child(
    profile: &ConfinementProfile,
    program: &str,
    args: &[&str],
) -> Result<ConfinedChild> {
    profile
        .validate()
        .map_err(|e| Error::Sandbox(e.to_string()))?;
    #[cfg(target_os = "macos")]
    {
        spawn_seatbelt(profile, program, args).map(in_place)
    }
    #[cfg(all(windows, not(target_os = "macos")))]
    {
        spawn_windows(profile, program, args)
    }
    #[cfg(all(target_os = "linux", not(any(target_os = "macos", windows))))]
    {
        spawn_linux(profile, program, args).map(in_place)
    }
    #[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
    {
        let _ = (program, args);
        log::warn!(
            "refusing to spawn {} unconfined on {} (no in-tree applicator)",
            profile
                .program
                .as_deref()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_else(|| program.to_string()),
            std::env::consts::OS
        );
        Err(Error::Sandbox(format!(
            "spawn confinement is not available on {} yet (no in-tree applicator for this platform); refusing to spawn {} unconfined",
            std::env::consts::OS,
            profile
                .program
                .as_deref()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_else(|| program.to_string()),
        )))
    }
}

/// Supervisors that exec the program in place: the child's id is
/// the program's.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn in_place(child: Child) -> ConfinedChild {
    let pid = child.id();
    ConfinedChild { child, pid }
}

/// macOS applicator: `sandbox-exec -p <profile> <program> <args>`.
#[cfg(target_os = "macos")]
fn spawn_seatbelt(profile: &ConfinementProfile, program: &str, args: &[&str]) -> Result<Child> {
    let sbpl = seatbelt::render_seatbelt(profile).map_err(|e| Error::Sandbox(e.to_string()))?;
    log::debug!("spawning {program} confined under a Seatbelt profile");
    Command::new("/usr/bin/sandbox-exec")
        .arg("-p")
        .arg(sbpl)
        .arg(program)
        .args(args)
        .spawn()
        .map_err(|e| Error::Sandbox(format!("failed to spawn sandbox-exec for {program}: {e}")))
}

/// Environment override for the Windows helper binary path. When
/// set (even to a nonexistent path) it is authoritative: a bogus
/// override fails closed rather than falling back to a search.
#[cfg(windows)]
const WINLAUNCH_ENV: &str = "SPIRAL_SANDBOX_WINLAUNCH";

/// Locate the `spiral-sandbox-winlaunch` supervisor binary:
/// `$SPIRAL_SANDBOX_WINLAUNCH` if set, else the binary beside (or
/// in an ancestor of) the current executable — the layout of a
/// Cargo target directory and of a shipped browser directory
/// alike. `None` means no applicator: fail closed.
#[cfg(windows)]
fn locate_winlaunch_helper() -> Option<std::path::PathBuf> {
    if let Ok(value) = std::env::var(WINLAUNCH_ENV) {
        if !value.is_empty() {
            let path = std::path::PathBuf::from(value);
            return if path.is_file() { Some(path) } else { None };
        }
    }
    let exe = std::env::current_exe().ok()?;
    let mut dir = exe.parent()?.to_path_buf();
    for _ in 0..6 {
        for name in ["spiral-sandbox-winlaunch.exe", "spiral-sandbox-winlaunch"] {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
        dir = dir.parent()?.to_path_buf();
    }
    None
}

/// Windows applicator (ADR 0028): drive the winlaunch supervisor.
///
/// The returned `Child` is the supervisor process, which waits on
/// the confined child and exits with its exit code (and whose job
/// handle keeps kill-on-close semantics: killing the supervisor
/// closes the job and terminates the confined child).
#[cfg(windows)]
fn spawn_windows(
    profile: &ConfinementProfile,
    program: &str,
    args: &[&str],
) -> Result<ConfinedChild> {
    use std::io::Read;
    use std::path::PathBuf;

    let helper = locate_winlaunch_helper().ok_or_else(|| {
        Error::Sandbox(format!(
            "windows confinement helper `spiral-sandbox-winlaunch` not found \
             (set {WINLAUNCH_ENV} or place it beside the executable); \
             refusing to spawn {program} unconfined"
        ))
    })?;
    let job = windows_spec::windows_job_spec(profile);
    let appcontainer = windows_spec::windows_appcontainer_spec(profile);
    let program_path: PathBuf = profile
        .program
        .clone()
        .unwrap_or_else(|| PathBuf::from(program));

    let seq = SPAWN_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let ready_file = std::env::temp_dir().join(format!(
        "spiral-winlaunch-ready-{}-{seq}-{nanos}.txt",
        std::process::id()
    ));
    // Per-spawn AppContainer profile: sharing one profile (and its
    // SID) across spawns would let an earlier confined process keep
    // the filesystem grants of a later one, and vice versa. The
    // helper deletes the profile when the child exits.
    let profile_name = format!(
        "{}-{}-{seq}",
        windows_spec::APP_CONTAINER_PROFILE_NAME,
        std::process::id()
    );
    let _ = std::fs::remove_file(&ready_file);

    let mut command = Command::new(&helper);
    command
        .arg("--ready-file")
        .arg(&ready_file)
        .arg("--mode")
        .arg("appcontainer")
        .arg("--appcontainer-name")
        .arg(&profile_name)
        .arg("--network-capability")
        .arg(if appcontainer.network_internet_capability {
            "internet"
        } else {
            "none"
        })
        .arg("--max-processes")
        .arg(
            job.max_active_processes
                .map(|n| n.to_string())
                .unwrap_or_else(|| "none".to_string()),
        )
        .arg("--kill-on-close")
        .arg(if job.kill_on_job_close { "1" } else { "0" })
        .arg("--breakaway-ok")
        .arg(if job.breakaway_ok { "1" } else { "0" });
    if let Some(bytes) = job.job_memory_limit_bytes {
        command.arg("--job-memory").arg(bytes.to_string());
    }
    for dir in &appcontainer.writable_dirs {
        command.arg("--writable").arg(dir);
    }
    // The browser's named-pipe server handle (value in this
    // process): the helper duplicates it and grants the
    // derived AppContainer SID on the handle before resuming
    // the child, whose connect the default pipe DACL refuses.
    // (`spawn_windows` runs in the browser process, so our pid
    // is the handle's owner.)
    if let Some(handle) = profile.ipc_pipe_handle {
        command
            .arg("--grant-pipe-handle")
            .arg(handle.to_string())
            .arg("--grant-pipe-owner-pid")
            .arg(std::process::id().to_string());
    }
    // Readable roots that are also writable keep their (stronger)
    // writable grant; passing them as readable too would let the
    // applicator's read grant replace the write grant.
    for dir in &profile.readable_dirs {
        if !appcontainer.writable_dirs.contains(dir) {
            command.arg("--readable").arg(dir);
        }
    }
    if let Some(cwd) = appcontainer.writable_dirs.first() {
        command.arg("--cwd").arg(cwd);
    }
    command
        .arg("--")
        .arg(&program_path)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped());
    log::debug!("spawning {program} confined via {}", helper.display());
    let mut child = command.spawn().map_err(|e| {
        Error::Sandbox(format!(
            "failed to spawn winlaunch helper {}: {e}",
            helper.display()
        ))
    })?;

    // Ready-file handshake: the helper writes OK/ERR before the
    // child is resumed (OK) or after killing it (ERR). Poll with
    // a generous deadline: first-spawn ACL grants on a cold
    // machine can be slow (see ADR 0028 probe log).
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
    loop {
        if let Ok(content) = std::fs::read_to_string(&ready_file) {
            let _ = std::fs::remove_file(&ready_file);
            if let Some(reported) = content.strip_prefix("OK") {
                let Some(pid) = reported.trim().parse::<u32>().ok().filter(|p| *p != 0) else {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(Error::Sandbox(format!(
                        "windows confinement helper reported no valid pid for {program}: {}",
                        content.trim()
                    )));
                };
                // Drain the helper's stderr pipe on a thread: the
                // confined child inherits its write end
                // (CreateProcessAsUserW with bInheritHandles), so an
                // unread pipe deadlocks any child that writes more
                // than the pipe buffer while the caller waits.
                // Forwarded verbatim, like inherited stderr on macOS.
                if let Some(mut pipe) = child.stderr.take() {
                    let _ = std::thread::spawn(move || {
                        use std::io::{Read, Write};
                        let mut buf = [0u8; 8192];
                        loop {
                            match pipe.read(&mut buf) {
                                Ok(0) | Err(_) => break,
                                Ok(n) => {
                                    let _ = std::io::stderr().write_all(&buf[..n]);
                                }
                            }
                        }
                    });
                }
                return Ok(ConfinedChild { child, pid });
            }
            let _ = child.kill();
            let _ = child.wait();
            let mut stderr = String::new();
            if let Some(mut pipe) = child.stderr.take() {
                let _ = pipe.read_to_string(&mut stderr);
            }
            return Err(Error::Sandbox(format!(
                "windows confinement helper refused to spawn {program}: {} {}",
                content.trim(),
                stderr.trim()
            )));
        }
        match child.try_wait() {
            Ok(Some(_status)) => {
                let mut stderr = String::new();
                if let Some(mut pipe) = child.stderr.take() {
                    let _ = pipe.read_to_string(&mut stderr);
                }
                let _ = std::fs::remove_file(&ready_file);
                return Err(Error::Sandbox(format!(
                    "windows confinement helper exited without a ready signal for {program}: {}",
                    stderr.trim()
                )));
            }
            Ok(None) => {
                if std::time::Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    // Surface the helper's own diagnostics (its
                    // last stderr lines name the stage it reached,
                    // e.g. with SPIRAL_WINLAUNCH_DEBUG=1) instead
                    // of discarding them: on the timeout path they
                    // are the only evidence of where it hung.
                    // Kill-on-close (always set in the job spec)
                    // ends the confined child with the helper, so
                    // the pipe reaches EOF.
                    let mut stderr = String::new();
                    if let Some(mut pipe) = child.stderr.take() {
                        let _ = pipe.read_to_string(&mut stderr);
                    }
                    let _ = std::fs::remove_file(&ready_file);
                    let stderr = stderr.trim();
                    let tail = if stderr.len() > 2000 {
                        let mut start = stderr.len() - 2000;
                        while !stderr.is_char_boundary(start) {
                            start += 1;
                        }
                        &stderr[start..]
                    } else {
                        stderr
                    };
                    let detail = if tail.is_empty() {
                        String::new()
                    } else {
                        format!("; helper stderr: {tail}")
                    };
                    return Err(Error::Sandbox(format!(
                        "windows confinement helper timed out after 120s spawning {program}; refusing to leave it unconfined{detail}"
                    )));
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = std::fs::remove_file(&ready_file);
                return Err(Error::Sandbox(format!(
                    "waiting for winlaunch helper for {program}: {e}"
                )));
            }
        }
    }
}

/// Environment override for the Linux helper binary path.
/// When set (even to a nonexistent path) it is authoritative:
/// a bogus override fails closed rather than falling back to
/// a search.
#[cfg(target_os = "linux")]
const LINUXLAUNCH_ENV: &str = "SPIRAL_SANDBOX_LINUXLAUNCH";

/// Locate the `spiral-sandbox-linuxlaunch` supervisor binary:
/// `$SPIRAL_SANDBOX_LINUXLAUNCH` if set, else the binary beside
/// (or in an ancestor of) the current executable — the layout
/// of a Cargo target directory and of a shipped browser
/// directory alike. `None` means no applicator: fail closed.
/// Note (round-2 review): a clean single-package run such as
/// `cargo test -p spiral-browser --test renderer_host_confined`
/// does not build this package's bins, so the helper is absent
/// and the spawn fails closed; the workspace build (CI
/// `test-linux`) builds it. Same property as the Windows
/// winlaunch helper.
#[cfg(target_os = "linux")]
fn locate_linuxlaunch_helper() -> Option<std::path::PathBuf> {
    if let Ok(value) = std::env::var(LINUXLAUNCH_ENV) {
        if !value.is_empty() {
            let path = std::path::PathBuf::from(value);
            return if path.is_file() { Some(path) } else { None };
        }
    }
    let exe = std::env::current_exe().ok()?;
    let mut dir = exe.parent()?.to_path_buf();
    for _ in 0..6 {
        let candidate = dir.join("spiral-sandbox-linuxlaunch");
        if candidate.is_file() {
            return Some(candidate);
        }
        dir = dir.parent()?.to_path_buf();
    }
    None
}

/// Linux applicator (ADR 0037): drive the linuxlaunch
/// supervisor. The returned `Child` is the helper process,
/// which execs the confined program after restricting itself
/// — same pid, so killing the child kills the program.
///
/// The profile crosses the process boundary as CLI flags (the
/// winlaunch shape). The ready file lives inside the profile's
/// first writable root because the helper writes its verdict
/// *after* restricting itself, when only granted paths are
/// writable. A profile with no writable root skips the
/// handshake: the helper still refuses to exec on any
/// applicator failure (exiting non-zero), which the caller
/// observes as a dead child rather than a confined spawn.
#[cfg(target_os = "linux")]
fn spawn_linux(profile: &ConfinementProfile, program: &str, args: &[&str]) -> Result<Child> {
    use super::NetworkAccess;

    let helper = locate_linuxlaunch_helper().ok_or_else(|| {
        Error::Sandbox(format!(
            "linux confinement helper `spiral-sandbox-linuxlaunch` not found \
             (set {LINUXLAUNCH_ENV} or place it beside the executable); \
             refusing to spawn {program} unconfined"
        ))
    })?;
    let program_path = profile
        .program
        .clone()
        .unwrap_or_else(|| std::path::PathBuf::from(program));

    let mut command = Command::new(&helper);
    let ready_file = profile.writable_dirs.first().map(|root| {
        let seq = SPAWN_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        root.join(format!(
            "spiral-linuxlaunch-ready-{}-{seq}-{nanos}.txt",
            std::process::id()
        ))
    });
    if let Some(ready) = &ready_file {
        command.arg("--ready-file").arg(ready);
        let _ = std::fs::remove_file(ready);
    }
    for dir in &profile.readable_dirs {
        command.arg("--readable").arg(dir);
    }
    for dir in &profile.writable_dirs {
        command.arg("--writable").arg(dir);
    }
    if let Some(socket) = &profile.ipc_socket {
        command.arg("--ipc-socket").arg(socket);
    }
    command
        .arg("--network")
        .arg(if profile.network == NetworkAccess::Allow {
            "allow"
        } else {
            "deny"
        })
        .arg("--children")
        .arg(if profile.allow_child_processes {
            "allow"
        } else {
            "deny"
        })
        .arg("--program")
        .arg(&program_path)
        .arg("--")
        .arg(&program_path)
        .args(args);
    log::debug!("spawning {program} confined via {}", helper.display());
    let mut child = command.spawn().map_err(|e| {
        Error::Sandbox(format!(
            "failed to spawn linuxlaunch helper {}: {e}",
            helper.display()
        ))
    })?;

    let Some(ready_file) = ready_file else {
        return Ok(child);
    };
    // Ready-file handshake: the helper writes OK after
    // Landlock + seccomp are installed, before exec; ERR (and
    // a non-zero exit, nothing execed) on any refusal.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    loop {
        // An empty read can observe the file between the
        // helper's create and write; treat it as "not ready
        // yet" and keep polling (round-1 review nit). Only a
        // non-empty verdict is acted on.
        let verdict = std::fs::read_to_string(&ready_file)
            .ok()
            .filter(|content| !content.is_empty());
        if let Some(content) = verdict {
            let _ = std::fs::remove_file(&ready_file);
            if content.starts_with("OK") {
                return Ok(child);
            }
            let _ = child.kill();
            let _ = child.wait();
            return Err(Error::Sandbox(format!(
                "linux confinement helper refused to spawn {program}: {}",
                content.trim()
            )));
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                let _ = std::fs::remove_file(&ready_file);
                return Err(Error::Sandbox(format!(
                    "linux confinement helper exited ({status}) without a ready signal \
                     for {program}; refusing to leave it unconfined"
                )));
            }
            Ok(None) => {
                if std::time::Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = std::fs::remove_file(&ready_file);
                    return Err(Error::Sandbox(format!(
                        "linux confinement helper timed out after 15s spawning {program}; \
                         refusing to leave it unconfined"
                    )));
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = std::fs::remove_file(&ready_file);
                return Err(Error::Sandbox(format!(
                    "waiting for linuxlaunch helper for {program}: {e}"
                )));
            }
        }
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use std::io::Read;
    use std::net::TcpListener;
    use std::path::PathBuf;

    struct Scratch {
        root: PathBuf,
        inside: PathBuf,
        outside: PathBuf,
    }

    impl Scratch {
        fn new(label: &str) -> Self {
            let root = std::env::temp_dir().join(format!(
                "spiral-spawn-confined-test-{}-{label}",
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

    fn helper_profile(scratch: &Scratch) -> ConfinementProfile {
        // /bin/sh as the confined program, with child processes
        // allowed so the shell can run its `touch`/`cat` helpers:
        // the write and network denies are what is under test.
        ConfinementProfile::new()
            .with_readable_dir(&scratch.inside)
            .with_readable_dir(&scratch.outside)
            .with_writable_dir(&scratch.inside)
            .with_program("/bin/sh")
            .with_child_processes_allowed(true)
    }

    fn run_sh(profile: &ConfinementProfile, script: &str) -> std::process::ExitStatus {
        let mut child = spawn_confined(profile, "/bin/sh", &["-c", script]).unwrap();
        // Drain stdout/stderr so a chatty child cannot block on a
        // full pipe; the scripts used here are quiet, but the
        // drain keeps the harness honest if that changes.
        let mut sink = Vec::new();
        if let Some(mut out) = child.stdout.take() {
            let _ = out.read_to_end(&mut sink);
        }
        child.wait().unwrap()
    }

    #[test]
    fn confined_child_writes_inside_but_not_outside() {
        let scratch = Scratch::new("writes");
        let profile = helper_profile(&scratch);

        let ok_file = scratch.inside.join("ok.txt");
        let status = run_sh(&profile, &format!("touch '{}'", ok_file.display()));
        assert!(status.success(), "inside write failed: {status:?}");
        assert!(ok_file.exists());

        let evil_file = scratch.outside.join("evil.txt");
        let status = run_sh(&profile, &format!("touch '{}'", evil_file.display()));
        assert!(!status.success(), "outside write must be blocked");
        assert!(!evil_file.exists(), "confined child wrote outside its root");
    }

    #[test]
    fn confined_child_cannot_reach_the_network() {
        let scratch = Scratch::new("network");
        let profile = helper_profile(&scratch);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let script = format!("echo probe > /dev/tcp/127.0.0.1/{port}");

        // Control: the same script unsandboxed connects, proving
        // the probe itself works on this machine.
        let control = Command::new("/bin/sh")
            .arg("-c")
            .arg(&script)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(control.success(), "unsandboxed control connect failed");
        assert!(
            listener.accept().is_ok(),
            "unsandboxed control never connected"
        );

        let status = run_sh(&profile, &script);
        assert!(!status.success(), "confined child reached the network");
        assert!(
            listener.accept().is_err(),
            "confined child connected despite the network deny"
        );
    }

    #[test]
    fn confined_child_cannot_exec_other_programs_when_forbidden() {
        // /bin/bash, not /bin/sh: on macOS /bin/sh execs the
        // /bin/bash variant internally, which the exec deny
        // (correctly) refuses as a different program. The profile
        // names the real binary, exactly as a renderer profile
        // names the renderer binary path.
        let scratch = Scratch::new("exec");
        let profile = ConfinementProfile::new()
            .with_readable_dir(&scratch.inside)
            .with_writable_dir(&scratch.inside)
            .with_program("/bin/bash")
            .with_child_processes_allowed(false);
        let target = scratch.inside.join("via-touch.txt");
        let mut child = spawn_confined(
            &profile,
            "/bin/bash",
            &["-c", &format!("touch '{}'", target.display())],
        )
        .unwrap();
        let status = child.wait().unwrap();
        // `touch` is a different program from /bin/bash, so the
        // exec deny refuses it even inside the writable root; the
        // shell builtin path (echo to an inherited fd) still runs.
        assert!(!status.success(), "confined child executed /bin/touch");
        assert!(!target.exists());
        let mut child = spawn_confined(&profile, "/bin/bash", &["-c", "echo builtin-ok"]).unwrap();
        let status = child.wait().unwrap();
        assert!(
            status.success(),
            "shell builtin should still run: {status:?}"
        );
    }

    #[test]
    fn invalid_profile_spawns_nothing() {
        let profile = ConfinementProfile::renderer("relative-scratch", "/bin/sh");
        let result = spawn_confined(&profile, "/bin/sh", &["-c", "true"]);
        assert!(matches!(result, Err(Error::Sandbox(_))));
    }
}

#[cfg(all(test, not(any(target_os = "macos", windows, target_os = "linux"))))]
mod tests {
    use super::*;

    #[test]
    fn spawn_confined_fails_closed_without_applicator() {
        let temp = std::env::temp_dir();
        // `current_exe()` is absolute on every platform, so
        // validation passes and the refusal is the missing
        // applicator alone (a literal `/bin/sh` also reads as a
        // relative path on Windows and would mask it).
        let profile = ConfinementProfile::renderer(&temp, std::env::current_exe().unwrap());
        let result = spawn_confined(&profile, "/bin/sh", &["-c", "true"]);
        assert!(
            matches!(result, Err(Error::Sandbox(_))),
            "spawn without an applicator must fail closed, got {result:?}"
        );
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn spawn_confined_linux_fails_closed_without_helper() {
        // Linux left the fail-closed set when the linuxlaunch
        // applicator landed (ADR 0037), but a missing helper
        // must still refuse with a typed error and spawn
        // nothing. The env override is authoritative: a bogus
        // path must not fall back to sibling search.
        let temp = std::env::temp_dir();
        let previous = std::env::var_os(LINUXLAUNCH_ENV);
        std::env::set_var(
            LINUXLAUNCH_ENV,
            temp.join("nonexistent-spiral-sandbox-linuxlaunch"),
        );
        let exe = std::env::current_exe().unwrap();
        let profile = ConfinementProfile::renderer(&temp, &exe);
        let result = spawn_confined(&profile, &exe.to_string_lossy(), &[]);
        match previous {
            Some(value) => std::env::set_var(LINUXLAUNCH_ENV, value),
            None => std::env::remove_var(LINUXLAUNCH_ENV),
        }
        match result {
            Err(Error::Sandbox(message)) => {
                assert!(message.contains("helper"), "unexpected refusal: {message}");
            }
            other => panic!("expected typed helper-missing refusal, got {other:?}"),
        }
    }

    #[test]
    fn invalid_profile_spawns_nothing_linux() {
        let exe = std::env::current_exe().unwrap();
        let profile = ConfinementProfile::renderer("relative-scratch", &exe);
        let result = spawn_confined(&profile, &exe.to_string_lossy(), &[]);
        assert!(matches!(result, Err(Error::Sandbox(_))));
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn spawn_confined_windows_fails_closed_without_helper() {
        // Windows left the fail-closed set when the winlaunch
        // applicator landed (ADR 0028), but a missing helper must
        // still refuse with a typed error and spawn nothing. The
        // env override is authoritative: a bogus path must not
        // fall back to sibling search.
        let temp = std::env::temp_dir();
        let previous = std::env::var_os(WINLAUNCH_ENV);
        std::env::set_var(
            WINLAUNCH_ENV,
            temp.join("nonexistent-spiral-sandbox-winlaunch.exe"),
        );
        let exe = std::env::current_exe().unwrap();
        let profile = ConfinementProfile::renderer(&temp, &exe);
        let result = spawn_confined(&profile, &exe.to_string_lossy(), &[]);
        match previous {
            Some(value) => std::env::set_var(WINLAUNCH_ENV, value),
            None => std::env::remove_var(WINLAUNCH_ENV),
        }
        match result {
            Err(Error::Sandbox(message)) => {
                assert!(message.contains("helper"), "unexpected refusal: {message}");
            }
            other => panic!("expected typed helper-missing refusal, got {other:?}"),
        }
    }

    #[test]
    fn invalid_profile_spawns_nothing_windows() {
        let exe = std::env::current_exe().unwrap();
        let profile = ConfinementProfile::renderer("relative-scratch", &exe);
        let result = spawn_confined(&profile, &exe.to_string_lossy(), &[]);
        assert!(matches!(result, Err(Error::Sandbox(_))));
    }
}
