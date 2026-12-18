//! Linux Landlock ruleset and seccomp-bpf syscall specifications.
//!
//! Provenance (ADR-0009): ported from Miton
//! `apps/desktop/src-tauri/src/shell_confinement/` Linux confinement
//! (owner grant — `docs/decisions/0009-miton-salvage.md`), recast
//! for Spiral's renderer processes.
//!
//! Honesty note, recorded rather than papered over: these types
//! are the exact rules a kernel applicator must install —
//! Landlock handled-access rights with a path-beneath rule per
//! profile root, and the seccomp syscall deny list — expressed as
//! data this crate can build and test. Applying them needs the
//! `landlock`/`seccompiler` crates, which are not in this tree,
//! and `spiral-sandbox`'s existing Linux dependencies (`caps`,
//! `rustix`) expose neither Landlock nor seccomp-bpf. Adding
//! those crates changes the workspace lockfile, which is outside
//! M2-13's `owns:`; until a task owns the lockfile update,
//! [`super::spawn::spawn_confined`] fails closed on Linux (error,
//! no child spawned) instead of pretending the rules are live.
//! The macOS Seatbelt applicator in [`super::spawn`] is the
//! mechanism that enforces today.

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
/// escape), kexec, and namespace joins. Process creation
/// (`execve`, `execveat`, `clone`, `clone3`, `fork`, `vfork`,
/// `unshare`) is denied exactly when the profile forbids child
/// processes — the same condition as the Seatbelt exec deny.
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
        denied.extend([
            "execve", "execveat", "clone", "clone3", "fork", "vfork", "unshare",
        ]);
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
        for name in ["execve", "clone3", "unshare", "mount", "ptrace", "bpf"] {
            assert!(spec.denied_syscalls.contains(&name), "missing {name}");
        }
        let permissive = ConfinementProfile::new().with_child_processes_allowed(true);
        let spec = seccomp_spec(&permissive);
        assert!(!spec.denied_syscalls.contains(&"execve"));
        assert!(!spec.denied_syscalls.contains(&"clone"));
        // The escape primitives stay denied either way.
        assert!(spec.denied_syscalls.contains(&"mount"));
        assert!(spec.denied_syscalls.contains(&"open_by_handle_at"));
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
