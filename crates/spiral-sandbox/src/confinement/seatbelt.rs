//! macOS Seatbelt (SBPL) rendering for a confinement profile.
//!
//! Provenance (ADR-0009): ported from Miton
//! `apps/desktop/src-tauri/src/shell_confinement/` macOS Seatbelt
//! profile generation (owner grant —
//! `docs/decisions/0009-miton-salvage.md`), recast for Spiral's
//! renderer processes.
//!
//! The generated profile starts from `(allow default)` and layers
//! explicit denies on top. A `(deny default)` base was measured on
//! macOS during M2-13 and aborted every `sandbox-exec` child
//! (`Abort trap: 6`, empty stderr) even with the usual mach/sysctl
//! allows: the dynamic loader and `sandbox-exec` itself need
//! operations a deny-default profile must enumerate exactly, and
//! getting one wrong fails closed in a way that hides the cause.
//! The layered form enforces the operations confinement exists
//! for — writes outside the writable root, network reachability,
//! executing other programs — while leaving the system operation
//! surface the loader needs untouched. Read confinement on macOS
//! is the recorded gap: SBPL's `require-not` filter takes a
//! single subpath, so "deny reads outside N roots" cannot be
//! expressed over an allow-default base; the Landlock rendering
//! ([`super::linux`]) carries read rules, and
//! [`crate::path_policy`] enforces readable roots at the API
//! layer. Nothing here claims otherwise.
//!
//! Reachability that matters, all measured through
//! `/usr/bin/sandbox-exec` (see `spawn.rs` tests): a write outside
//! the writable root fails with EPERM, a TCP connect fails when
//! the network is denied, and a unix-socket connect to the named
//! IPC socket succeeds for exactly that path.
//!
//! Two rendering details the tests pinned down: profile roots are
//! rendered canonicalised (Seatbelt matches the resolved path, so
//! a `/var/...` temp root spelled through the `/var` →
//! `/private/var` symlink would deny the writes it meant to
//! allow), and the exec deny names the program's exact path —
//! shim binaries that internally exec a variant (macOS
//! `/bin/sh` → `/bin/bash`) must name the real binary, or the
//! deny refuses the shim's own startup.

use std::path::Path;

use crate::path_policy::canonical_with_existing_ancestor;

use super::{ConfinementError, ConfinementProfile, NetworkAccess};

/// Escape a path for a double-quoted SBPL string.
///
/// Backslash and double-quote are escaped; control characters
/// (which would break the line-oriented profile grammar) are
/// refused by the caller-visible error instead of being mangled.
///
/// # Errors
///
/// Returns [`ConfinementError::UnrepresentablePath`] when the path
/// needs a textual form or contains a control character.
fn sbpl_string(path: &Path) -> Result<String, ConfinementError> {
    let text = path
        .to_str()
        .ok_or_else(|| ConfinementError::UnrepresentablePath {
            path: path.to_path_buf(),
        })?;
    if text.chars().any(|c| c.is_control()) {
        return Err(ConfinementError::UnrepresentablePath {
            path: path.to_path_buf(),
        });
    }
    let mut escaped = String::with_capacity(text.len() + 2);
    for ch in text.chars() {
        if ch == '\\' || ch == '"' {
            escaped.push('\\');
        }
        escaped.push(ch);
    }
    Ok(format!("\"{escaped}\""))
}

/// Render `profile` as a Seatbelt (SBPL) profile string for
/// `/usr/bin/sandbox-exec -p`.
///
/// Write confinement is expressed for exactly one writable root
/// (the renderer scratch directory): zero writable roots deny all
/// writes, more than one is an error rather than a silently
/// widened or narrowed rule — see
/// [`ConfinementError::SeatbeltWritableRoots`].
///
/// # Errors
///
/// Returns the first rendering refusal encountered.
pub fn render_seatbelt(profile: &ConfinementProfile) -> Result<String, ConfinementError> {
    profile.validate()?;
    let mut out = String::new();
    out.push_str("; spiral-sandbox (M2-13) Seatbelt profile for a confined renderer process\n");
    out.push_str("(version 1)\n");
    out.push_str("(allow default)\n");
    match profile.writable_dirs.len() {
        0 => out.push_str("(deny file-write*)\n"),
        1 => {
            // Seatbelt matches subpaths against the resolved
            // filesystem path: a profile root spelled through a
            // symlink (macOS `/var` → `/private/var` in temp
            // directories) would otherwise deny the very writes it
            // meant to allow. Render the canonical root.
            let root_path = canonical_with_existing_ancestor(&profile.writable_dirs[0]);
            let root = sbpl_string(&root_path)?;
            out.push_str(&format!(
                "(deny file-write* (require-not (subpath {root})))\n"
            ));
        }
        count => {
            return Err(ConfinementError::SeatbeltWritableRoots { count });
        }
    }
    if profile.network == NetworkAccess::Deny {
        out.push_str("(deny network*)\n");
        if let Some(socket) = &profile.ipc_socket {
            let socket_path = canonical_with_existing_ancestor(socket);
            let socket = sbpl_string(&socket_path)?;
            out.push_str(&format!(
                "(allow network-outbound (remote unix-socket (path {socket})))\n"
            ));
        }
    }
    if !profile.allow_child_processes {
        let program = profile
            .program
            .as_deref()
            .ok_or(ConfinementError::ProgramRequired)?;
        let program = sbpl_string(program)?;
        out.push_str(&format!(
            "(deny process-exec (require-not (literal {program})))\n"
        ));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::confinement::NetworkAccess;
    use std::path::PathBuf;

    #[test]
    fn renderer_profile_denies_writes_network_and_other_programs() {
        // `temp_dir()` and `current_exe()` are absolute on every
        // platform (a literal `/usr/bin/...` is not absolute on
        // Windows, where validation would refuse it); the SBPL
        // must name the program path verbatim.
        let scratch = std::env::temp_dir();
        let program = std::env::current_exe().unwrap();
        let profile = ConfinementProfile::renderer(&scratch, &program)
            .with_ipc_socket(scratch.join("ipc.sock"));
        let text = render_seatbelt(&profile).unwrap();
        assert!(text.contains("(version 1)"));
        assert!(text.contains("(deny file-write* (require-not (subpath \""));
        assert!(text.contains("(deny network*)"));
        assert!(text.contains("ipc.sock"));
        assert!(text.contains("(remote unix-socket (path \""));
        let literal = format!("(literal {:?})", program.to_str().unwrap());
        assert!(text.contains(&literal), "profile missing {literal}: {text}");
    }

    #[test]
    fn network_allow_and_child_processes_omit_their_denies() {
        let temp = std::env::temp_dir();
        let profile = ConfinementProfile::new()
            .with_writable_dir(&temp)
            .with_program(std::env::current_exe().unwrap())
            .with_network(NetworkAccess::Allow)
            .with_child_processes_allowed(true);
        let text = render_seatbelt(&profile).unwrap();
        assert!(!text.contains("(deny network*)"));
        assert!(!text.contains("(deny process-exec"));
    }

    #[test]
    fn zero_writable_roots_deny_all_writes() {
        let profile = ConfinementProfile::new()
            .with_readable_dir(std::env::temp_dir())
            .with_program(std::env::current_exe().unwrap())
            .with_child_processes_allowed(true);
        let text = render_seatbelt(&profile).unwrap();
        assert!(text.contains("(deny file-write*)\n"));
    }

    #[test]
    fn multiple_writable_roots_are_refused_not_widened() {
        let temp = std::env::temp_dir();
        let profile = ConfinementProfile::new()
            .with_writable_dir(&temp)
            .with_writable_dir(temp.join("sub"))
            .with_program(std::env::current_exe().unwrap())
            .with_child_processes_allowed(true);
        // The second root need not exist for the count refusal:
        // validation runs first, so make both roots real.
        std::fs::create_dir_all(temp.join("sub")).unwrap();
        let result = render_seatbelt(&profile);
        let _ = std::fs::remove_dir(temp.join("sub"));
        assert!(matches!(
            result,
            Err(ConfinementError::SeatbeltWritableRoots { count: 2 })
        ));
    }

    /// A test-only absolute path built from `temp_dir()` so the
    /// literal is absolute on every platform (a hardcoded
    /// `/tmp/...` is not on Windows, where it would read as
    /// root-relative and the escaper test is about escaping, not
    /// platform path grammar).
    fn escaped_test_path() -> PathBuf {
        std::env::temp_dir().join("a\"b\\c")
    }

    #[test]
    fn sbpl_strings_escape_quotes_and_backslashes() {
        let program = std::env::current_exe().unwrap();
        let profile =
            ConfinementProfile::renderer(std::env::temp_dir().join("with \"quote\""), &program);
        // The scratch dir does not exist, so validation refuses
        // before rendering; check the escaper directly instead.
        assert!(matches!(
            profile.validate(),
            Err(ConfinementError::UnusableDirectory { .. })
        ));
        let path = escaped_test_path();
        let rendered = sbpl_string(&path).unwrap();
        // The quote and backslash arrive escaped, so the raw
        // characters never appear unescaped in the profile text.
        assert!(rendered.contains("\\\""), "quote not escaped: {rendered}");
        assert!(
            rendered.contains("\\\\"),
            "backslash not escaped: {rendered}"
        );
        assert!(rendered.starts_with('"') && rendered.ends_with('"'));
    }
}
