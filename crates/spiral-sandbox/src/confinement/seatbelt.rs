//! macOS Seatbelt (SBPL) rendering for a confinement profile.
//!
//! Provenance (ADR-0009): ported from Miton
//! `apps/desktop/src-tauri/src/shell_confinement/` macOS Seatbelt
//! profile generation (owner grant —
//! `docs/decisions/0009-miton-salvage.md`), recast for Spiral's
//! renderer processes.
//!
//! Two bases are rendered, selected by
//! [`ConfinementProfile::base_policy`]:
//!
//! - [`super::BasePolicy::AllowDefault`] profiles (the default for
//!   [`ConfinementProfile::new`], hence every helper profile) start
//!   from `(allow default)` and layer explicit denies on top, as
//!   M2-13 shipped. That form enforces writes outside the writable
//!   root, network reachability and executing other programs, but
//!   cannot deny reads: SBPL's `require-not` filter takes a single
//!   subpath, so "deny reads outside N roots" cannot be expressed
//!   over an allow-default base.
//! - [`super::BasePolicy::DenyDefault`] profiles (the renderer
//!   preset) start from `(deny default)` and enumerate exactly the
//!   allows a renderer-shaped program needs, as measured in M3-25
//!   (ADR 0034): exec of the literal program only, no fork, reads
//!   of the program and dyld images, the root directory's data,
//!   ancestor-directory metadata for path resolution, the sysctl
//!   names libSystem probes at startup, the readable/writable
//!   roots, and the one IPC unix socket. M2-13's naive flip to
//!   `(deny default)` aborted every child (`Abort trap: 6`, empty
//!   stderr); the M3-25 allow set was found by tracing denials
//!   with `log stream --predicate 'sender == "Sandbox"'` and
//!   ablating each candidate rule, and each rendered allow carries
//!   a comment recording how it was found. Reads outside the
//!   allowed roots fail, as do TCP and exec of other programs.
//!
//! Reachability that matters, all measured through
//! `/usr/bin/sandbox-exec`: a write outside the writable root
//! fails with EPERM, a TCP connect fails when the network is
//! denied, and a unix-socket connect to the named IPC socket
//! succeeds for exactly that path (see the `spawn.rs` tests for
//! the allow-default form and `tests/confined_renderer.rs` for
//! the deny-default renderer form).
//!
//! Two rendering details the tests pinned down: profile roots are
//! rendered canonicalised (Seatbelt matches the resolved path, so
//! a `/var/...` temp root spelled through the `/var` →
//! `/private/var` symlink would deny the writes it meant to
//! allow), and the exec deny names the program's exact path —
//! shim binaries that internally exec a variant (macOS
//! `/bin/sh` → `/bin/bash`) must name the real binary, or the
//! deny refuses the shim's own startup.

use std::path::{Path, PathBuf};

use crate::path_policy::canonical_with_existing_ancestor;

use super::{BasePolicy, ConfinementError, ConfinementProfile, NetworkAccess};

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

/// sysctl names the dynamic loader and libSystem probe on every
/// program start, traced in M3-25 (ADR 0034) via
/// `log stream --predicate 'sender == "Sandbox"'` while candidate
/// deny-default profiles ran `/bin/echo` and a Rust fixture under
/// `/usr/bin/sandbox-exec`. Ablation on that machine showed
/// `hw.pagesize_compat` is fatal to omit (Rust std sizes its stack
/// guard page from it and aborts: "failed to allocate a guard
/// page"); the rest are libSystem startup probes the loader
/// issues unconditionally, pinned here so startup does not rely
/// on their failure fallbacks.
const RENDERER_SYSCTLS: &[&str] = &[
    "security.mac.lockdown_mode_state",
    "kern.bootargs",
    "hw.pagesize_compat",
    "kern.osproductversion",
    "kern.iossupportversion",
    "kern.osvariant_status",
    "hw.ephemeral_storage",
];

/// Render `profile` as a Seatbelt (SBPL) profile string for
/// `/usr/bin/sandbox-exec -p`.
///
/// [`BasePolicy::AllowDefault`] profiles write confinement for
/// exactly one writable root (the renderer scratch directory):
/// zero writable roots deny all writes, more than one is an error
/// rather than a silently widened or narrowed rule — see
/// [`ConfinementError::SeatbeltWritableRoots`].
/// [`BasePolicy::DenyDefault`] profiles instead enumerate one
/// allow rule per readable/writable root, so any number of roots
/// renders exactly.
///
/// # Errors
///
/// Returns the first rendering refusal encountered.
pub fn render_seatbelt(profile: &ConfinementProfile) -> Result<String, ConfinementError> {
    profile.validate()?;
    match profile.base_policy {
        BasePolicy::AllowDefault => render_allow_default(profile),
        BasePolicy::DenyDefault => render_deny_default(profile),
    }
}

/// The M2-13 layered form: `(allow default)` plus explicit denies.
fn render_allow_default(profile: &ConfinementProfile) -> Result<String, ConfinementError> {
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
        for socket in &profile.ipc_sockets {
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

/// Every ancestor directory of `path`, including `/` itself,
/// nearest first. Used for the metadata-only traversal allows:
/// exec and path resolution stat each ancestor along the way.
fn ancestor_dirs(path: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut current = path.parent().map(Path::to_path_buf);
    while let Some(dir) = current {
        let parent = dir.parent().map(Path::to_path_buf);
        out.push(dir);
        current = parent;
    }
    out
}

/// The M3-25 measured form: `(deny default)` plus the explicit
/// allow set a renderer-shaped program needs. Every allow carries
/// a comment recording how it was found (ADR 0034); nothing here
/// is allowed by analogy with the allow-default form.
fn render_deny_default(profile: &ConfinementProfile) -> Result<String, ConfinementError> {
    let mut out = String::new();
    out.push_str(
        "; spiral-sandbox (M3-25) deny-default Seatbelt profile for a confined renderer process\n",
    );
    out.push_str("(version 1)\n(deny default)\n");

    // Canonical forms first: Seatbelt matches the resolved path,
    // so a profile root spelled through a symlink (macOS
    // `/var` -> `/private/var`, `/tmp` -> `/private/tmp`) would
    // otherwise deny the very operations it meant to allow. The
    // traced failure mode: `sandbox-exec` resolved a `/tmp/...`
    // program to `/private/tmp/...` and a literal spelled the
    // short way never matched, so exec failed EPERM.
    let canonical_program = profile
        .program
        .as_deref()
        .map(canonical_with_existing_ancestor);
    let canonical_readable: Vec<PathBuf> = profile
        .readable_dirs
        .iter()
        .map(|d| canonical_with_existing_ancestor(d))
        .collect();
    let canonical_writable: Vec<PathBuf> = profile
        .writable_dirs
        .iter()
        .map(|d| canonical_with_existing_ancestor(d))
        .collect();
    let canonical_socket: Vec<PathBuf> = profile
        .ipc_sockets
        .iter()
        .map(|s| canonical_with_existing_ancestor(s))
        .collect();

    if profile.allow_child_processes {
        out.push_str("; this profile allows child processes\n(allow process-fork)\n");
        out.push_str("(allow process-exec)\n");
    } else {
        let program = canonical_program
            .as_deref()
            .ok_or(ConfinementError::ProgramRequired)?;
        let program = sbpl_string(program)?;
        // Traced (ADR 0034): exec of any other program (e.g.
        // `/bin/echo` from a confined Rust fixture, fork+exec via
        // `Command`) fails EPERM; only the literal program path
        // may exec, and fork is denied explicitly.
        out.push_str(&format!(
            "; only the literal program may exec; fork denied (traced EPERM)\n(allow process-exec (literal {program}))\n(deny process-fork)\n"
        ));
    }

    // Loader/runtime reads. The program and dyld literals are
    // pinned because dyld probes those image paths at startup
    // (traced denies for the Cryptexes dyld-cache locations);
    // ablation on the M3-25 machine ran without them via the
    // kernel's shared-cache load, so they are defence against
    // cache-miss configurations, not load-bearing there.
    out.push_str("; loader image reads, literal paths only (traced dyld probes)\n");
    match &canonical_program {
        Some(program) => {
            let program = sbpl_string(program)?;
            out.push_str(&format!(
                "(allow file-read* (literal {program}) (literal \"/usr/lib/dyld\"))\n"
            ));
        }
        None => out.push_str("(allow file-read* (literal \"/usr/lib/dyld\"))\n"),
    }
    // Traced fatal (ADR 0034): without read-data on the root
    // directory alone, dyld/libSystem abort at startup (exit 134,
    // empty stderr) for both `/bin/echo` and a Rust fixture.
    // The literal `/` path only — never a subpath.
    out.push_str("; root directory data for loader startup (traced fatal without it)\n");
    out.push_str("(allow file-read-data (path \"/\"))\n");
    let sysctls: Vec<String> = RENDERER_SYSCTLS
        .iter()
        .map(|name| format!("(sysctl-name \"{name}\")"))
        .collect();
    out.push_str(&format!(
        "; sysctl-read names libSystem probes at startup (traced; hw.pagesize_compat fatal without it)\n(allow sysctl-read {})\n",
        sysctls.join(" ")
    ));

    // Ancestor metadata: traced fatal for the program path —
    // without it `sandbox-exec`'s own execvp failed EPERM while
    // resolving the program (`deny file-read-metadata` on each
    // ancestor). Metadata only (stat/traversal), no data: the
    // ancestors of every spelled and canonical profile path.
    let mut ancestors = std::collections::BTreeSet::new();
    let mut ancestor_sources: Vec<PathBuf> = vec![PathBuf::from("/usr/lib/dyld")];
    ancestor_sources.extend(profile.readable_dirs.iter().cloned());
    ancestor_sources.extend(profile.writable_dirs.iter().cloned());
    ancestor_sources.extend(profile.program.iter().cloned());
    ancestor_sources.extend(profile.ipc_sockets.iter().cloned());
    ancestor_sources.extend(canonical_readable.iter().cloned());
    ancestor_sources.extend(canonical_writable.iter().cloned());
    ancestor_sources.extend(canonical_program.iter().cloned());
    ancestor_sources.extend(canonical_socket.iter().cloned());
    for source in &ancestor_sources {
        for dir in ancestor_dirs(source) {
            ancestors.insert(dir);
        }
    }
    let mut metadata_filters = Vec::with_capacity(ancestors.len());
    for dir in &ancestors {
        metadata_filters.push(format!("(path {})", sbpl_string(dir)?));
    }
    out.push_str(&format!(
        "; ancestor-directory metadata for path resolution (traced: execvp EPERM without it)\n(allow file-read-metadata {})\n",
        metadata_filters.join(" ")
    ));

    // Profile roots: one allow rule per root, canonicalised.
    // Reads cover readable and writable roots (a process that
    // writes its scratch must be able to read it back); writes
    // cover writable roots only. Anything outside fails EPERM —
    // traced for a seeded secret file and for `/etc/hosts`.
    out.push_str("; readable roots (traced: reads outside fail EPERM)\n");
    let mut read_roots = std::collections::BTreeSet::new();
    read_roots.extend(canonical_readable.iter().chain(canonical_writable.iter()));
    for root in &read_roots {
        // A readable root that is a file (a single system file
        // such as `/etc/resolv.conf`) renders as a literal
        // allow for exactly that path, never a subpath that
        // would also cover siblings under a directory of the
        // same name.
        if root.is_file() {
            out.push_str(&format!(
                "(allow file-read* (literal {}))\n",
                sbpl_string(root)?
            ));
        } else {
            out.push_str(&format!(
                "(allow file-read* (subpath {}))\n",
                sbpl_string(root)?
            ));
        }
    }
    out.push_str("; writable roots (traced: writes outside fail EPERM)\n");
    for root in &canonical_writable {
        out.push_str(&format!(
            "(allow file-write* (subpath {}))\n",
            sbpl_string(root)?
        ));
    }

    // Network: denied by the default; the explicit deny keeps
    // this rendering's shape parallel to the allow-default form
    // (the socket allow after it is the measured exception:
    // connect+ping/pong to exactly the named socket succeeded,
    // TCP to a loopback listener failed EPERM).
    out.push_str("(deny network*)\n");
    if profile.network == NetworkAccess::Allow {
        out.push_str("(allow network*)\n");
        // The macOS system-configuration dynamic store, which
        // the hickory resolver reads at startup to build its
        // configuration (measured in M3-08: without mach access
        // resolver init fails with "failed to access System
        // Configuration dynamic store" and every navigation
        // errors before dialling). Named service only.
        out.push_str(
            "; system-configuration dynamic store for resolver startup (traced M3-08: deny mach-lookup com.apple.SystemConfiguration.configd)\n(allow mach-lookup (global-name \"com.apple.SystemConfiguration.configd\"))\n",
        );
    } else {
        for socket in &canonical_socket {
            out.push_str(&format!(
                "; a named IPC unix socket (traced connect succeeds; TCP fails)\n(allow network-outbound (remote unix-socket (path {})))\n",
                sbpl_string(socket)?
            ));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::confinement::NetworkAccess;
    use std::path::PathBuf;

    #[test]
    fn renderer_profile_is_deny_default() {
        // `temp_dir()` and `current_exe()` are absolute on every
        // platform (a literal `/usr/bin/...` is not absolute on
        // Windows, where validation would refuse it). The
        // renderer preset opts into the measured deny-default
        // base (M3-25, ADR 0034): the rendered text must start
        // from `(deny default)` and enumerate only the traced
        // allows — exec of the literal (canonical) program, no
        // fork, scratch read/write, the one IPC socket, and the
        // loader/runtime reads.
        let scratch = std::env::temp_dir();
        let program = std::env::current_exe().unwrap();
        let profile = ConfinementProfile::renderer(&scratch, &program)
            .with_ipc_socket(scratch.join("ipc.sock"));
        assert_eq!(profile.base_policy, BasePolicy::DenyDefault);
        let text = render_seatbelt(&profile).unwrap();
        assert!(
            text.contains("(version 1)"),
            "profile missing version: {text}"
        );
        assert!(text.contains("(deny default)"), "not deny-default: {text}");
        assert!(
            !text.contains("(allow default)"),
            "deny-default profile must not allow by default: {text}"
        );
        assert!(!text.contains("(allow process-fork)"));
        assert!(text.contains("(deny process-fork)"));
        let canonical_program = canonical_with_existing_ancestor(&program);
        let literal = format!(
            "(allow process-exec (literal {:?}))",
            canonical_program.to_str().unwrap()
        );
        assert!(text.contains(&literal), "profile missing {literal}: {text}");
        assert!(text.contains("(allow file-write* (subpath \""));
        assert!(text.contains("(allow file-read* (subpath \""));
        assert!(text.contains("(deny network*)"));
        assert!(text.contains("ipc.sock"));
        assert!(text.contains("(remote unix-socket (path \""));
        assert!(
            text.contains("(sysctl-name \"hw.pagesize_compat\")"),
            "profile missing fatal sysctl: {text}"
        );
        assert!(text.contains("(allow file-read-data (path \"/\"))"));
        assert!(text.contains("(literal \"/usr/lib/dyld\")"));
    }

    #[test]
    fn helper_profile_without_opt_in_stays_allow_default() {
        // The pre-M3-25 behaviour is load-bearing for helper
        // profiles (and the spawn.rs tests): `new()` must keep
        // rendering `(allow default)` with layered denies.
        let temp = std::env::temp_dir();
        let profile = ConfinementProfile::new()
            .with_writable_dir(&temp)
            .with_program(std::env::current_exe().unwrap())
            .with_child_processes_allowed(true);
        assert_eq!(profile.base_policy, BasePolicy::AllowDefault);
        let text = render_seatbelt(&profile).unwrap();
        assert!(
            text.contains("(allow default)"),
            "helper profile changed base: {text}"
        );
        assert!(!text.contains("(deny default)"));
    }

    #[test]
    fn deny_default_renders_multiple_writable_roots() {
        // The one-writable-root refusal is an artefact of the
        // allow-default `require-not` form; the deny-default
        // form enumerates one allow per root, so two writable
        // roots render exactly instead of erroring.
        let temp = std::env::temp_dir();
        let extra = temp.join("spiral-deny-default-extra-root");
        std::fs::create_dir_all(&extra).unwrap();
        let profile = ConfinementProfile::renderer(&temp, std::env::current_exe().unwrap())
            .with_writable_dir(&extra);
        let result = render_seatbelt(&profile);
        let _ = std::fs::remove_dir(&extra);
        let text = result.unwrap();
        let extra_literal = format!(
            "(allow file-write* (subpath {:?}))",
            canonical_with_existing_ancestor(&extra).to_str().unwrap()
        );
        assert!(
            text.contains(&extra_literal),
            "missing {extra_literal}: {text}"
        );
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
