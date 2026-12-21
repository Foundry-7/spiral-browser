//! Linux Landlock ruleset and seccomp-bpf syscall specifications.
//!
//! Provenance (ADR-0009): ported from Miton
//! `apps/desktop/src-tauri/src/shell_confinement/` Linux confinement
//! (owner grant — `docs/decisions/0009-miton-salvage.md`), recast
//! for Spiral's renderer processes.
//!
//! These types are the exact rules the kernel applicator
//! installs — Landlock handled-access rights with a path-beneath
//! rule per profile root, and the seccomp syscall deny list —
//! expressed as data this crate can build and test on any
//! platform. Since M3-08 (ADR 0037) the applicator is real: the
//! `spiral-sandbox-linuxlaunch` supervisor binary (`src/bin/`,
//! Linux-only) renders this spec through the `landlock` and
//! `seccompiler` crates, restricts itself, installs the seccomp
//! filter, and execs the confined program — the supervisor-exec
//! shape that keeps our code free of `unsafe` (the
//! `pre_exec` fork hook is an `unsafe` std API, and this
//! workspace keeps zero `unsafe` in engine crates). Two spec
//! entries are applicator-shaped rather than blanket denials and
//! are documented on [`seccomp_spec`]: `execve` (gated by
//! Landlock `Execute` grants, not seccomp, because the
//! supervisor's own exec is the transition into the confined
//! program) and `clone` (flag-filtered so thread creation
//! survives while process creation does not).

use std::path::PathBuf;

use super::{ConfinementError, ConfinementProfile};

/// One Landlock access right (Landlock ABI naming, without the
/// crate's bitflags wrapper).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AccessRight {
    /// Execute a file (`LANDLOCK_ACCESS_FS_EXECUTE`).
    Execute,
    /// Write to a file (`LANDLOCK_ACCESS_FS_WRITE_FILE`).
    WriteFile,
    /// Read a file (`LANDLOCK_ACCESS_FS_READ_FILE`).
    ReadFile,
    /// List a directory (`LANDLOCK_ACCESS_FS_READ_DIR`).
    ReadDir,
    /// Remove a directory (`LANDLOCK_ACCESS_FS_REMOVE_DIR`).
    RemoveDir,
    /// Remove a file (`LANDLOCK_ACCESS_FS_REMOVE_FILE`).
    RemoveFile,
    /// Create a character device (`LANDLOCK_ACCESS_FS_MAKE_CHAR`).
    MakeChar,
    /// Create a directory (`LANDLOCK_ACCESS_FS_MAKE_DIR`).
    MakeDir,
    /// Create a regular file (`LANDLOCK_ACCESS_FS_MAKE_REG`).
    MakeReg,
    /// Create a UNIX socket (`LANDLOCK_ACCESS_FS_MAKE_SOCK`).
    MakeSock,
    /// Create a FIFO (`LANDLOCK_ACCESS_FS_MAKE_FIFO`).
    MakeFifo,
    /// Create a block device (`LANDLOCK_ACCESS_FS_MAKE_BLOCK`).
    MakeBlock,
    /// Create a symbolic link (`LANDLOCK_ACCESS_FS_MAKE_SYM`).
    MakeSym,
    /// Link/relocate files (`LANDLOCK_ACCESS_FS_REFER`).
    Refer,
    /// Truncate a file (`LANDLOCK_ACCESS_FS_TRUNCATE`).
    Truncate,
    /// Connect to a pathname UNIX-domain socket
    /// (`LANDLOCK_ACCESS_FS_RESOLVE_UNIX`, Landlock ABI v9+;
    /// absent on older kernels, where pathname-socket connect
    /// is governed by `WriteFile` on the socket path).
    ResolveUnix,
}

/// A Landlock path-beneath rule: `access` rights on `path` and
/// everything under it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LandlockPathRule {
    /// The root the rights apply beneath (inclusive).
    pub path: PathBuf,
    /// The rights granted under the path.
    pub access: Vec<AccessRight>,
}

/// A complete Landlock ruleset description: the handled access
/// rights for the ruleset plus one path-beneath rule per profile
/// root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LandlockRuleset {
    /// Every right any rule grants (the ruleset's handled set).
    pub handled_access: Vec<AccessRight>,
    /// One rule per readable or writable root.
    pub rules: Vec<LandlockPathRule>,
}

/// Render `profile` to a Landlock ruleset.
///
/// Readable roots get read rights; writable roots additionally
/// get the write-side rights a scratch directory needs (create,
/// remove, truncate, link). The confined program's own path gets
/// execute rights so the loader can start it — Landlock denies
/// execution outside granted paths by default once `Execute` is
/// handled.
///
/// # Errors
///
/// Returns [`ConfinementError::ProgramRequired`] via validation
/// when a child-process-free profile names no program.
pub fn render_landlock(profile: &ConfinementProfile) -> Result<LandlockRuleset, ConfinementError> {
    profile.validate()?;
    let mut rules: Vec<LandlockPathRule> = Vec::new();
    for dir in &profile.readable_dirs {
        push_rule(
            &mut rules,
            LandlockPathRule {
                path: dir.clone(),
                access: vec![AccessRight::ReadFile, AccessRight::ReadDir],
            },
        );
    }
    for dir in &profile.writable_dirs {
        push_rule(
            &mut rules,
            LandlockPathRule {
                path: dir.clone(),
                access: vec![
                    AccessRight::ReadFile,
                    AccessRight::WriteFile,
                    AccessRight::ReadDir,
                    AccessRight::RemoveDir,
                    AccessRight::RemoveFile,
                    AccessRight::MakeDir,
                    AccessRight::MakeReg,
                    AccessRight::MakeSock,
                    AccessRight::MakeFifo,
                    AccessRight::MakeSym,
                    AccessRight::Refer,
                    AccessRight::Truncate,
                ],
            },
        );
    }
    if let Some(program) = &profile.program {
        push_rule(
            &mut rules,
            LandlockPathRule {
                path: program.clone(),
                access: vec![AccessRight::Execute, AccessRight::ReadFile],
            },
        );
    }
    if let Some(socket) = &profile.ipc_socket {
        // The one named IPC socket: connect needs write-side
        // rights on the socket path (`WriteFile`, plus
        // `ResolveUnix` where the kernel has it — ABI v9+).
        // The applicator drops rights its kernel ABI does not
        // have, so naming the full set here is exact on every
        // kernel that can enforce each part of it.
        push_rule(
            &mut rules,
            LandlockPathRule {
                path: socket.clone(),
                access: vec![
                    AccessRight::ReadFile,
                    AccessRight::WriteFile,
                    AccessRight::ResolveUnix,
                ],
            },
        );
    }
    let mut handled: Vec<AccessRight> = Vec::new();
    for rule in &rules {
        for right in &rule.access {
            if !handled.contains(right) {
                handled.push(*right);
            }
        }
    }
    Ok(LandlockRuleset {
        handled_access: handled,
        rules,
    })
}

/// Merge `rule` into `rules`, unioning access rights when an
/// identical path already has a rule (a scratch directory that is
/// both readable and writable must appear once, with both sets).
fn push_rule(rules: &mut Vec<LandlockPathRule>, rule: LandlockPathRule) {
    if let Some(existing) = rules.iter_mut().find(|r| r.path == rule.path) {
        for right in rule.access {
            if !existing.access.contains(&right) {
                existing.access.push(right);
            }
        }
    } else {
        rules.push(rule);
    }
}

/// The seccomp-bpf syscall specification for a confined process:
/// syscalls that must return `EPERM` (never kill, so a renderer
/// bug surfaces as a failed call rather than a vanishing
/// process).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeccompSpec {
    /// Syscall names to deny outright.
    pub denied_syscalls: Vec<&'static str>,
}

/// The spec for `profile`.
///
/// Always denied (no renderer needs them; each is a known escape
/// or persistence primitive): module loading, mount/pivot
/// operations, `ptrace` and cross-process memory access, kernel
/// reboot/swap controls, `open_by_handle_at` (handle-based path
/// escape), kexec, and namespace joins. Process creation is
/// denied exactly when the profile forbids child processes —
/// the same condition as the Seatbelt exec deny — with two
/// applicator-shaped exceptions, both recorded in ADR 0037:
///
/// - `execve` is **not** seccomp-denied. The linuxlaunch
///   supervisor must exec the confined program after installing
///   restrictions, and seccomp cannot distinguish that one
///   transition from a later re-exec. Enforcement therefore
///   comes from Landlock: `Execute` is handled and granted only
///   on the program's own path (plus the loader's system
///   runtime directories), so a confined process asking to exec
///   anything else fails `EACCES`. `execveat` *is* denied here:
///   nothing in the spawn path needs it.
/// - `clone` is **not** blanket-denied (thread creation is
///   `clone` with `CLONE_THREAD`; a blanket deny would break
///   every multithreaded renderer). The applicator denies
///   `clone` unless the `CLONE_THREAD` flag bit is set, and
///   denies `clone3` in this mode — with `ENOSYS`, not
///   `EPERM`: glibc ≥2.34 `pthread_create` tries `clone3`
///   first and falls back to `clone` only on `ENOSYS`
///   (an `EPERM` there is fatal to thread creation, caught
///   in review round 1 of M3-08).
///   `fork`/`vfork` are denied outright: both are process
///   creation without the thread flag.
#[must_use]
pub fn seccomp_spec(profile: &ConfinementProfile) -> SeccompSpec {
    let mut denied: Vec<&'static str> = vec![
        "init_module",
        "finit_module",
        "delete_module",
        "mount",
        "umount2",
        "pivot_root",
        "move_mount",
        "open_tree",
        "ptrace",
        "process_vm_readv",
        "process_vm_writev",
        "reboot",
        "swapon",
        "swapoff",
        "open_by_handle_at",
        "kexec_load",
        "kexec_file_load",
        "setns",
        "bpf",
        "perf_event_open",
        "userfaultfd",
    ];
    if !profile.allow_child_processes {
        // `execve` and `clone` are deliberately absent: see the
        // doc comment above (Landlock-gated exec, flag-filtered
        // clone). Everything listed here is a blanket syscall
        // denial in the installed filter.
        denied.extend(["execveat", "clone3", "fork", "vfork", "unshare"]);
    }
    SeccompSpec {
        denied_syscalls: denied,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renderer_ruleset_grants_scratch_and_program_execute() {
        let temp = std::env::temp_dir();
        let scratch = temp.join("spiral-landlock-scratch");
        std::fs::create_dir_all(&scratch).unwrap();
        let profile = ConfinementProfile::renderer(&scratch, std::env::current_exe().unwrap());
        let ruleset = render_landlock(&profile).expect("render");
        // Scratch is both readable and writable: one merged rule
        // carrying both right sets.
        let scratch_rule = ruleset
            .rules
            .iter()
            .find(|r| r.path == scratch)
            .expect("scratch rule");
        assert!(scratch_rule.access.contains(&AccessRight::ReadDir));
        assert!(scratch_rule.access.contains(&AccessRight::WriteFile));
        assert!(scratch_rule.access.contains(&AccessRight::Truncate));
        let program_rule = ruleset
            .rules
            .iter()
            .find(|r| r.access.contains(&AccessRight::Execute))
            .expect("program rule");
        assert!(program_rule.access.contains(&AccessRight::Execute));
        assert!(ruleset.handled_access.contains(&AccessRight::Execute));
        let _ = std::fs::remove_dir(&scratch);
    }

    #[test]
    fn seccomp_spec_denies_creation_only_without_children() {
        let confined = ConfinementProfile::renderer(
            std::env::temp_dir().join("spiral-seccomp-scratch"),
            std::env::current_exe().unwrap(),
        );
        let spec = seccomp_spec(&confined);
        for name in [
            "execveat", "clone3", "fork", "vfork", "unshare", "mount", "ptrace", "bpf",
        ] {
            assert!(spec.denied_syscalls.contains(&name), "missing {name}");
        }
        // ADR 0037: exec is Landlock-gated and clone is
        // flag-filtered by the applicator, so neither is a
        // blanket denial in the spec.
        assert!(!spec.denied_syscalls.contains(&"execve"));
        assert!(!spec.denied_syscalls.contains(&"clone"));
        let permissive = ConfinementProfile::new().with_child_processes_allowed(true);
        let spec = seccomp_spec(&permissive);
        assert!(!spec.denied_syscalls.contains(&"execveat"));
        assert!(!spec.denied_syscalls.contains(&"clone3"));
        assert!(!spec.denied_syscalls.contains(&"fork"));
        // The escape primitives stay denied either way.
        assert!(spec.denied_syscalls.contains(&"mount"));
        assert!(spec.denied_syscalls.contains(&"open_by_handle_at"));
    }

    #[test]
    fn ipc_socket_gets_connect_rule() {
        let temp = std::env::temp_dir();
        let scratch = temp.join("spiral-landlock-ipc-scratch");
        std::fs::create_dir_all(&scratch).unwrap();
        let socket = temp.join("spiral-landlock-ipc.sock");
        let profile = ConfinementProfile::renderer(&scratch, std::env::current_exe().unwrap())
            .with_ipc_socket(&socket);
        let ruleset = render_landlock(&profile).expect("render");
        let socket_rule = ruleset
            .rules
            .iter()
            .find(|r| r.path == socket)
            .expect("ipc socket rule");
        assert!(socket_rule.access.contains(&AccessRight::WriteFile));
        assert!(socket_rule.access.contains(&AccessRight::ResolveUnix));
        let _ = std::fs::remove_dir(&scratch);
    }

    #[test]
    fn render_landlock_refuses_unrenderable_profiles() {
        let profile = ConfinementProfile::renderer("relative-scratch", "/bin/sh");
        assert!(matches!(
            render_landlock(&profile),
            Err(ConfinementError::RelativeDirectory { .. })
        ));
    }
}
