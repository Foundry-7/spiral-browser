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
//! network while succeeding at both inside the profile.
//!
//! On Linux and Windows the kernel applicators are not in this
//! tree (see [`super::linux`] and [`super::windows`] for the
//! recorded reason: they need crates/FFI the current dependency
//! set and the no-`unsafe` rule do not admit, and adding crates
//! needs a lockfile this task does not own). There,
//! `spawn_confined` returns an error and spawns nothing —
//! fail-closed, never log-and-continue. The old
//! `Sandbox::init` placeholder, which set `active = true` after
//! logging the platform name, is deleted: nothing in this crate
//! claims a confinement it did not install.

use std::process::Child;
#[cfg(target_os = "macos")]
use std::process::Command;

use spiral_core::{Error, Result};

#[cfg(target_os = "macos")]
use super::seatbelt;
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
    profile
        .validate()
        .map_err(|e| Error::Sandbox(e.to_string()))?;
    #[cfg(target_os = "macos")]
    {
        spawn_seatbelt(profile, program, args)
    }
    #[cfg(not(target_os = "macos"))]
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
            "spawn confinement is not available on {} yet (Linux Landlock/seccomp and Windows Job Object applicators are not in-tree); refusing to spawn {} unconfined",
            std::env::consts::OS,
            profile
                .program
                .as_deref()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_else(|| program.to_string()),
        )))
    }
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

#[cfg(all(test, not(target_os = "macos")))]
mod tests {
    use super::*;

    #[test]
    fn spawn_confined_fails_closed_off_macos() {
        let temp = std::env::temp_dir();
        // `current_exe()` is absolute on every platform, so
        // validation passes and the refusal is the missing
        // applicator alone (a literal `/bin/sh` also reads as a
        // relative path on Windows and would mask it).
        let profile = ConfinementProfile::renderer(&temp, std::env::current_exe().unwrap());
        let result = spawn_confined(&profile, "/bin/sh", &["-c", "true"]);
        assert!(
            matches!(result, Err(Error::Sandbox(_))),
            "off-macOS spawn must fail closed, got {result:?}"
        );
    }
}
