//! Windows Job Object limits and restricted-token specifications.
//!
//! Provenance (ADR-0009): ported from Miton
//! `apps/desktop/src-tauri/src/shell_confinement/` Windows
//! confinement (owner grant — `docs/decisions/0009-miton-salvage.md`),
//! recast for Spiral's renderer processes.
//!
//! As with the Linux rendering ([`super::linux`]), these types are
//! the exact limits a Win32 applicator must install —
//! `JOB_OBJECT_LIMIT_*` flags for the job, `TOKEN_INFORMATION`
//! privilege removals for the restricted token — expressed as
//! data. Applying them needs Win32 FFI (`CreateJobObject`,
//! `AssignProcessToJobObject`, `CreateRestrictedToken`), and this
//! crate carries no `unsafe` (AGENTS.md §6: zero `unsafe` in
//! engine crates), so [`super::spawn::spawn_confined`] fails
//! closed on Windows today: error, no child spawned. The data is
//! tested here so the applicator, when a task owns the FFI
//! surface, installs exactly what was reviewed.

use super::ConfinementProfile;

/// Process limits for a Windows Job Object wrapping the confined
/// process, mirroring `JOB_OBJECT_BASIC_LIMIT_INFORMATION` plus
/// the kill-on-close association flags.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowsJobSpec {
    /// `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`: closing the last job
    /// handle terminates every process in the job, so a crashed
    /// or exited browser never orphans a renderer.
    pub kill_on_job_close: bool,
    /// `JOB_OBJECT_LIMIT_ACTIVE_PROCESS`: maximum live processes
    /// in the job (`None` in Win32 terms means the field is
    /// ignored; this spec always sets it).
    pub max_active_processes: Option<u32>,
    /// `JOB_OBJECT_LIMIT_JOB_MEMORY`: per-job committed memory
    /// ceiling in bytes, when the profile sets one.
    pub job_memory_limit_bytes: Option<u64>,
    /// `JOB_OBJECT_LIMIT_BREAKAWAY_OK` must stay unset: a confined
    /// process may not break away from its job (that is the
    /// standard job-escape).
    pub breakaway_ok: bool,
}

/// The job spec for `profile`: one active process (the renderer
/// itself) unless the profile allows child processes, in which
/// case a small bounded allowance covers helpers.
#[must_use]
pub fn windows_job_spec(profile: &ConfinementProfile) -> WindowsJobSpec {
    WindowsJobSpec {
        kill_on_job_close: true,
        max_active_processes: Some(if profile.allow_child_processes { 8 } else { 1 }),
        job_memory_limit_bytes: None,
        breakaway_ok: false,
    }
}

/// A restricted-token specification mirroring
/// `CreateRestrictedToken` with `DISABLE_MAX_PRIVILEGE`,
/// `SANDBOX_INERT` and `LUA_TOKEN` semantics: the named
/// privileges are removed, the token cannot be impersonated by
/// others, and only explicitly granted rights remain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestrictedTokenSpec {
    /// Privilege names to disable/remove from the token
    /// (`Se*Privilege` identifiers as Win32 expects them).
    pub disabled_privileges: Vec<&'static str>,
}

/// The token spec for `profile`.
///
/// Removed regardless of profile shape: debug/impersonation
/// (cross-process games), driver loading, shutdown, ownership
/// seizure, and backup/restore (arbitrary-read primitives). A
/// renderer needs none of them.
#[must_use]
pub fn restricted_token_spec(_profile: &ConfinementProfile) -> RestrictedTokenSpec {
    RestrictedTokenSpec {
        disabled_privileges: vec![
            "SeDebugPrivilege",
            "SeImpersonatePrivilege",
            "SeLoadDriverPrivilege",
            "SeShutdownPrivilege",
            "SeTakeOwnershipPrivilege",
            "SeBackupPrivilege",
            "SeRestorePrivilege",
            "SeSecurityPrivilege",
            "SeSystemEnvironmentPrivilege",
            "SeCreateTokenPrivilege",
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renderer_job_is_single_process_and_kill_on_close() {
        let profile = ConfinementProfile::renderer("/tmp/scratch", "C:\\renderer.exe");
        let spec = windows_job_spec(&profile);
        assert!(spec.kill_on_job_close);
        assert_eq!(spec.max_active_processes, Some(1));
        assert!(!spec.breakaway_ok);
    }

    #[test]
    fn child_allowing_profile_gets_bounded_process_allowance() {
        let profile = ConfinementProfile::new().with_child_processes_allowed(true);
        let spec = windows_job_spec(&profile);
        assert_eq!(spec.max_active_processes, Some(8));
        assert!(spec.kill_on_job_close);
        assert!(!spec.breakaway_ok);
    }

    #[test]
    fn restricted_token_strips_escape_privileges() {
        let profile = ConfinementProfile::renderer("/tmp/scratch", "C:\\renderer.exe");
        let spec = restricted_token_spec(&profile);
        for name in [
            "SeDebugPrivilege",
            "SeImpersonatePrivilege",
            "SeLoadDriverPrivilege",
            "SeBackupPrivilege",
        ] {
            assert!(spec.disabled_privileges.contains(&name), "missing {name}");
        }
    }
}
