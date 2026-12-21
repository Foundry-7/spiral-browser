//! OS confinement profiles for renderer processes.
//!
//! Provenance (ADR-0009): ported from Miton
//! `apps/desktop/src-tauri/src/shell_confinement/` (owner grant —
//! `docs/decisions/0009-miton-salvage.md`), recast for Spiral's
//! per-site renderer processes (ADR 0008: isolated processes are
//! the default for untrusted web content). One platform-neutral
//! [`ConfinementProfile`] describes what a confined process may do;
//! the submodules render it to each operating system's mechanism:
//!
//! - [`seatbelt`] — macOS Seatbelt (SBPL) text, applied for real at
//!   spawn time by [`spawn::spawn_confined`] through
//!   `/usr/bin/sandbox-exec`;
//! - [`linux`] — Landlock ruleset and seccomp-bpf syscall spec,
//!   applied for real on Linux by the `spiral-sandbox-linuxlaunch`
//!   supervisor binary (ADR 0037);
//! - [`windows`] — Job Object limits, restricted-token spec, and
//!   AppContainer spec as data, applied on Windows by the
//!   `spiral-sandbox-winlaunch` helper crate (ADR 0028);
//! - [`spawn`] — the fail-closed spawn entry point: it applies the
//!   profile where an applicator exists (macOS Seatbelt, Windows
//!   AppContainer+Job) and returns an error everywhere else
//!   rather than running the child unconfined.
//!
//! Nothing in this module logs and continues: a profile that
//! cannot be rendered or applied is an error the caller surfaces,
//! and a child that cannot be confined is never spawned at all.

pub mod linux;
pub mod seatbelt;
pub mod spawn;
pub mod windows;

use std::path::{Path, PathBuf};

/// Whether a confined process may reach the network at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetworkAccess {
    /// No network access (the renderer default: the browser
    /// process owns networking; renderers talk only over the IPC
    /// channel).
    Deny,
    /// Network access is permitted (trusted helper processes
    /// only; never the untrusted-web renderer preset).
    Allow,
}

/// Why a confinement profile was refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ConfinementError {
    /// A profile directory was relative; confinement roots must be
    /// absolute so the kernel rules name exactly one place.
    #[error("confinement directory {path:?} is relative; an absolute directory is required")]
    RelativeDirectory {
        /// The refused directory.
        path: PathBuf,
    },
    /// A directory named by the profile does not exist or cannot
    /// be inspected.
    #[error("confinement directory {path:?} cannot be used: {reason}")]
    UnusableDirectory {
        /// The refused directory.
        path: PathBuf,
        /// The underlying OS error text.
        reason: String,
    },
    /// A Seatbelt profile can express the write confinement for at
    /// most one writable root (the `require-not` filter takes a
    /// single subpath); the renderer preset has exactly one
    /// scratch root by construction.
    #[error("Seatbelt rendering needs exactly one writable root, got {count}")]
    SeatbeltWritableRoots {
        /// The number of writable roots requested.
        count: usize,
    },
    /// A profile that forbids child processes must name the one
    /// program it confines (the exec deny needs a literal path).
    #[error("profile forbids child processes but names no program to confine")]
    ProgramRequired,
    /// A path carried a character Seatbelt string syntax cannot
    /// represent safely.
    #[error("path {path:?} contains a character confinement profiles cannot represent")]
    UnrepresentablePath {
        /// The refused path.
        path: PathBuf,
    },
}

/// Which base policy a Seatbelt rendering starts from.
///
/// Only the macOS Seatbelt rendering ([`seatbelt::render_seatbelt`])
/// consults this field today: Landlock is an allow-list by
/// construction and the Windows applicator ignores it. The field
/// exists so the renderer preset can opt into the measured
/// deny-default Seatbelt base (M3-25, ADR 0034) without changing
/// the behaviour of helper profiles built with
/// [`ConfinementProfile::new`], whose allow-default rendering and
/// tests predate it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BasePolicy {
    /// `(allow default)` with explicit denies layered on top: the
    /// original M2-13 rendering for helper processes.
    #[default]
    AllowDefault,
    /// `(deny default)` with an explicit, measured allow set: the
    /// renderer preset's base (M3-25, ADR 0034).
    DenyDefault,
}

/// What a confined process may do: the platform-neutral profile
/// every renderer (`linux::render_landlock`,
/// `seatbelt::render_seatbelt`, `windows::windows_job_spec`) is
/// rendered from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfinementProfile {
    /// Directories the process may read.
    pub readable_dirs: Vec<PathBuf>,
    /// Directories the process may write. The renderer preset has
    /// exactly one: its scratch directory.
    pub writable_dirs: Vec<PathBuf>,
    /// Whether the process may reach the network.
    pub network: NetworkAccess,
    /// Whether the confined program may execute other programs.
    pub allow_child_processes: bool,
    /// The program being confined, when it is a single named
    /// binary (required when `allow_child_processes` is false so
    /// the exec deny can name it literally).
    pub program: Option<PathBuf>,
    /// The browser IPC endpoints a confined renderer may connect
    /// to even when `network` is [`NetworkAccess::Deny`] (the main
    /// channel and, since M3-34, the socket broker channel): each
    /// a unix socket path on Unix (macOS Seatbelt renders a
    /// unix-socket exception for exactly this path; Landlock
    /// grants socket connect rights on it) and the named-pipe
    /// path on Windows (rendered profiles must never widen
    /// TCP/IP).
    pub ipc_sockets: Vec<PathBuf>,
    /// Windows only: the raw handle values, *in the spawning
    /// (browser) process*, of the named-pipe server instances
    /// named by `ipc_sockets`. The winlaunch helper duplicates
    /// it into its own process and grants the derived
    /// AppContainer SID on the handle before resuming the
    /// child — by-name security APIs do not work on pipes
    /// (`ERROR_INVALID_PARAMETER` as file, `ERROR_BAD_PATHNAME`
    /// as kernel object; measured on `test-windows`, M3-08).
    /// A plain integer crosses the API so no `unsafe` enters
    /// `spiral-ipc` or `spiral-browser`.
    pub ipc_pipe_handles: Vec<u64>,
    /// The base policy the Seatbelt rendering starts from
    /// (see [`BasePolicy`]). Defaults to
    /// [`BasePolicy::AllowDefault`]; the renderer preset enables
    /// [`BasePolicy::DenyDefault`].
    pub base_policy: BasePolicy,
}

impl ConfinementProfile {
    /// A profile with no permissions beyond what the builders add.
    #[must_use]
    pub fn new() -> Self {
        Self {
            readable_dirs: Vec::new(),
            writable_dirs: Vec::new(),
            network: NetworkAccess::Deny,
            allow_child_processes: false,
            program: None,
            ipc_sockets: Vec::new(),
            ipc_pipe_handles: Vec::new(),
            base_policy: BasePolicy::AllowDefault,
        }
    }

    /// The renderer preset: read and write only `scratch_dir`, no
    /// network, no child processes, confined to `program`.
    ///
    /// This is the profile ADR 0008's hybrid isolation applies to
    /// every per-site renderer process for untrusted content. On
    /// macOS its Seatbelt rendering starts from `(deny default)`
    /// with the measured allow set of ADR 0034 (M3-25); the Linux
    /// and Windows renderings are unaffected by the base policy.
    #[must_use]
    pub fn renderer(scratch_dir: impl AsRef<Path>, program: impl AsRef<Path>) -> Self {
        let scratch = scratch_dir.as_ref().to_path_buf();
        Self {
            readable_dirs: vec![scratch.clone()],
            writable_dirs: vec![scratch],
            network: NetworkAccess::Deny,
            allow_child_processes: false,
            program: Some(program.as_ref().to_path_buf()),
            ipc_sockets: Vec::new(),
            ipc_pipe_handles: Vec::new(),
            base_policy: BasePolicy::DenyDefault,
        }
    }

    /// Add a readable directory.
    #[must_use]
    pub fn with_readable_dir(mut self, dir: impl AsRef<Path>) -> Self {
        self.readable_dirs.push(dir.as_ref().to_path_buf());
        self
    }

    /// Add a writable directory.
    #[must_use]
    pub fn with_writable_dir(mut self, dir: impl AsRef<Path>) -> Self {
        self.writable_dirs.push(dir.as_ref().to_path_buf());
        self
    }

    /// Set the network access.
    #[must_use]
    pub fn with_network(mut self, network: NetworkAccess) -> Self {
        self.network = network;
        self
    }

    /// Allow (or forbid) the confined program executing others.
    #[must_use]
    pub fn with_child_processes_allowed(mut self, allowed: bool) -> Self {
        self.allow_child_processes = allowed;
        self
    }

    /// Name the confined program (required when child processes
    /// are forbidden).
    #[must_use]
    pub fn with_program(mut self, program: impl AsRef<Path>) -> Self {
        self.program = Some(program.as_ref().to_path_buf());
        self
    }

    /// Add an IPC endpoint the confined process may connect to
    /// while the network is denied (see [`Self::ipc_sockets`]).
    #[must_use]
    pub fn with_ipc_socket(mut self, socket: impl AsRef<Path>) -> Self {
        self.ipc_sockets.push(socket.as_ref().to_path_buf());
        self
    }

    /// Add the raw handle value of a Windows named-pipe server
    /// instance (see [`Self::ipc_pipe_handles`]).
    #[must_use]
    pub fn with_ipc_pipe_handle(mut self, handle: u64) -> Self {
        self.ipc_pipe_handles.push(handle);
        self
    }

    /// Set the base policy the Seatbelt rendering starts from
    /// (see [`BasePolicy`]).
    #[must_use]
    pub fn with_base_policy(mut self, policy: BasePolicy) -> Self {
        self.base_policy = policy;
        self
    }

    /// Check the profile is renderable: every directory is an
    /// absolute, existing directory, and a child-process-free
    /// profile names a program.
    ///
    /// # Errors
    ///
    /// Returns the first [`ConfinementError`] found.
    pub fn validate(&self) -> Result<(), ConfinementError> {
        for dir in self
            .readable_dirs
            .iter()
            .chain(self.writable_dirs.iter())
            .chain(self.program.iter())
            .chain(self.ipc_sockets.iter())
        {
            validate_absolute_dir(dir, &self.readable_dirs, &self.writable_dirs)?;
        }
        if !self.allow_child_processes && self.program.is_none() {
            return Err(ConfinementError::ProgramRequired);
        }
        Ok(())
    }
}

impl Default for ConfinementProfile {
    fn default() -> Self {
        Self::new()
    }
}

/// Validate one path in any role: writable roots must be
/// existing directories; readable roots must exist but may be
/// files (a renderer legitimately reads single system files
/// such as `/etc/resolv.conf`, and renderers that name files
/// must not be refused for not naming directories); the
/// program and IPC socket are files, so they only need to be
/// absolute here (existence is the spawn call's business, and
/// a socket path's file comes and goes).
fn validate_absolute_dir(
    path: &Path,
    readable: &[PathBuf],
    writable: &[PathBuf],
) -> Result<(), ConfinementError> {
    if !path.is_absolute() {
        return Err(ConfinementError::RelativeDirectory {
            path: path.to_path_buf(),
        });
    }
    let path_buf = path.to_path_buf();
    if writable.contains(&path_buf) {
        let metadata =
            std::fs::metadata(path).map_err(|e| ConfinementError::UnusableDirectory {
                path: path.to_path_buf(),
                reason: e.to_string(),
            })?;
        if !metadata.is_dir() {
            return Err(ConfinementError::UnusableDirectory {
                path: path.to_path_buf(),
                reason: "exists but is not a directory".to_string(),
            });
        }
    } else if readable.contains(&path_buf) {
        std::fs::metadata(path).map_err(|e| ConfinementError::UnusableDirectory {
            path: path.to_path_buf(),
            reason: e.to_string(),
        })?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renderer_preset_is_confined() {
        // `temp_dir()` and `current_exe()` are absolute on every
        // platform (a literal `/tmp/...` is not absolute on
        // Windows); the preset must store them verbatim.
        let scratch = std::env::temp_dir().join("spiral-renderer-preset-scratch");
        let program = std::env::current_exe().unwrap();
        let profile = ConfinementProfile::renderer(&scratch, &program);
        assert_eq!(profile.writable_dirs, vec![scratch.clone()]);
        assert_eq!(profile.readable_dirs, vec![scratch]);
        assert_eq!(profile.network, NetworkAccess::Deny);
        assert!(!profile.allow_child_processes);
        assert_eq!(profile.program, Some(program));
        assert_eq!(profile.base_policy, BasePolicy::DenyDefault);
    }

    #[test]
    fn validate_rejects_relative_directories() {
        let profile = ConfinementProfile::renderer("scratch", std::env::current_exe().unwrap());
        assert!(matches!(
            profile.validate(),
            Err(ConfinementError::RelativeDirectory { .. })
        ));
    }

    #[test]
    fn validate_rejects_missing_directories_and_programless_profiles() {
        let missing = ConfinementProfile::renderer(
            std::env::temp_dir().join("spiral-nonexistent-scratch-dir"),
            std::env::current_exe().unwrap(),
        );
        assert!(matches!(
            missing.validate(),
            Err(ConfinementError::UnusableDirectory { .. })
        ));

        let temp = std::env::temp_dir();
        let programless = ConfinementProfile::new()
            .with_readable_dir(&temp)
            .with_writable_dir(&temp);
        assert!(matches!(
            programless.validate(),
            Err(ConfinementError::ProgramRequired)
        ));
    }

    #[test]
    fn builders_accumulate() {
        let temp = std::env::temp_dir();
        let socket = temp.join("ipc.sock");
        let profile = ConfinementProfile::new()
            .with_readable_dir(&temp)
            .with_program(std::env::current_exe().unwrap())
            .with_network(NetworkAccess::Allow)
            .with_child_processes_allowed(true)
            .with_ipc_socket(&socket)
            .with_ipc_socket(temp.join("broker.sock"));
        assert_eq!(profile.network, NetworkAccess::Allow);
        assert!(profile.allow_child_processes);
        assert_eq!(profile.ipc_sockets, vec![socket, temp.join("broker.sock")]);
        assert!(profile.validate().is_ok());
    }
}
