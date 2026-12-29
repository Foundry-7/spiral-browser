//! `spiral-sandbox-winlaunch` — Windows confined-spawn supervisor.
//!
//! Spawned by `spiral-sandbox`'s `spawn_confined` on Windows (the
//! supervisor shape mirrors macOS `sandbox-exec`): this process
//! creates a Job Object from the reviewed `WindowsJobSpec`, builds
//! the confined token (restricted token, or AppContainer token in
//! `appcontainer` mode), creates the target process *suspended*
//! with `CreateProcessAsUser`, assigns it to the job, signals
//! readiness through the ready file, resumes it, waits, and exits
//! with the child's exit code.
//!
//! This crate is the workspace's single designated holder of Win32
//! FFI (ADR 0028): `unsafe` lives here and nowhere else in the
//! engine crates. The parent (`spawn_confined`) learns of any
//! applicator failure synchronously via the ready file and fails
//! closed with a typed `Error::Sandbox` — a child that could not be
//! confined is never left running unconfined.
//!
//! Protocol (all arguments are literal `Command` args):
//!
//! ```text
//! spiral-sandbox-winlaunch \
//!   --ready-file <path> --mode jobonly|appcontainer \  (jobonly is
//!   diagnostic-only and refused unless SPIRAL_WINLAUNCH_ALLOW_JOBONLY=1)
//!   --appcontainer-name <name> --network-capability none|internet \
//!   --max-processes <n|--none> --kill-on-close <0|1> \
//!   [--job-memory <bytes>] [--disable-privilege <SeName>]... \
//!   [--writable <dir>]... [--cwd <dir>] \
//!   -- <program> [args...]
//! ```
//!
//! The ready file is written (atomically, via rename in the same
//! directory) before the child is resumed: `OK <pid>` on success or
//! `ERR <message>` on any applicator failure. Applicator failure
//! exits 2 after killing the suspended child if one was created.

use std::process::ExitCode;

#[cfg(not(windows))]
fn main() -> ExitCode {
    eprintln!("spiral-sandbox-winlaunch: Windows only");
    ExitCode::from(3)
}

#[cfg(windows)]
fn main() -> ExitCode {
    win::run()
}

/// Platform-independent grant planning shared by the Windows
/// applicator (M3-48): which objects a launch grants to its
/// AppContainer SID, in which order, and which ACEs are that
/// launch's own. Kept outside the `cfg(windows)` module so the
/// planning and the ACE-byte rules carry unit tests on every
/// platform; the Win32 calls that consume these plans stay in
/// `win`. Gated to Windows and test builds: on other targets the
/// helper is an inert stub and the plans would be dead code.
#[cfg(any(windows, test))]
mod grant_logic {
    use std::path::{Path, PathBuf};

    /// How a grant is written to its object.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(crate) enum GrantKind {
        /// By-name DACL edit (`SetNamedSecurityInfoW`): refreshes
        /// inherited entries below the object, so the entry reaches
        /// files already inside. Only for writable/readable roots.
        ByName,
        /// Handle-based DACL edit (`SetKernelObjectSecurity`):
        /// touches that object alone, at constant cost whatever is
        /// below it (M3-35). For ancestors and the program.
        ObjectOnly,
    }

    /// One planned grant: `rights` (an access mask) for the
    /// launch's SID on `path`, written via `kind`.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub(crate) struct GrantTarget {
        pub(crate) path: PathBuf,
        pub(crate) kind: GrantKind,
        pub(crate) rights: u32,
        pub(crate) inheritance: u32,
        /// Fatal grants (the roots and the program) fail the
        /// launch when refused; best-effort ones (ancestors) are
        /// traced and skipped, as before M3-48. The program grant
        /// became fatal in fix round 5: a launch whose program
        /// grant could not be added proceeded on whatever default
        /// access the binary happened to carry, so a full access
        /// list silently launched instead of failing closed.
        pub(crate) fatal: bool,
    }

    /// The rights masks the Windows caller passes per role. The
    /// planner only arranges them; the values are Win32 generic
    /// masks chosen by the caller.
    #[derive(Debug, Clone, Copy)]
    pub(crate) struct GrantRights {
        pub(crate) full: u32,
        pub(crate) read_execute: u32,
        pub(crate) traverse: u32,
    }

    /// Ancestors of `dir`, nearest first, excluding the drive
    /// root (Everyone-traversable; its DACL write stalls on CI —
    /// M3-15).
    pub(crate) fn ancestors_of(dir: &Path) -> Vec<PathBuf> {
        let mut out = Vec::new();
        let mut cur = dir.parent().map(PathBuf::from);
        while let Some(p) = cur {
            if p.as_os_str().is_empty() || p.parent().is_none() {
                break;
            }
            out.push(p.clone());
            cur = p.parent().map(PathBuf::from);
        }
        out
    }

    fn push_target(out: &mut Vec<GrantTarget>, target: GrantTarget) {
        // Shared ancestors are granted once per launch, not once
        // per role that needs them: the already-granted check
        // would make repeats no-ops, but each repeat still costs
        // a DACL read on a hot launch path.
        if let Some(existing) = out.iter_mut().find(|t| {
            t.path == target.path
                && t.kind == target.kind
                && t.rights == target.rights
                && t.inheritance == target.inheritance
        }) {
            existing.fatal |= target.fatal;
            return;
        }
        out.push(target);
    }

    /// The full grant plan for one launch, in the order the
    /// applicator has always made the grants (M3-48 keeps one
    /// list so granting, revoking on exit, and sweeping a killed
    /// helper's residue all walk the same objects): traverse on
    /// every ancestor of each writable root, then the inheriting
    /// full grant on the root; the same shape for readable roots
    /// with read+execute; traverse on the program's ancestors and
    /// its parent; read+execute on the program itself.
    pub(crate) fn grant_targets(
        writable_dirs: &[PathBuf],
        readable_dirs: &[PathBuf],
        program: &Path,
        rights: GrantRights,
    ) -> Vec<GrantTarget> {
        let mut out: Vec<GrantTarget> = Vec::new();
        for dir in writable_dirs {
            for anc in ancestors_of(dir) {
                push_target(
                    &mut out,
                    GrantTarget {
                        path: anc,
                        kind: GrantKind::ObjectOnly,
                        rights: rights.traverse,
                        inheritance: 0,
                        fatal: false,
                    },
                );
            }
            push_target(
                &mut out,
                GrantTarget {
                    path: dir.clone(),
                    kind: GrantKind::ByName,
                    rights: rights.full,
                    inheritance: 0x3, // OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE
                    fatal: true,
                },
            );
        }
        for dir in readable_dirs {
            for anc in ancestors_of(dir) {
                push_target(
                    &mut out,
                    GrantTarget {
                        path: anc,
                        kind: GrantKind::ObjectOnly,
                        rights: rights.traverse,
                        inheritance: 0,
                        fatal: false,
                    },
                );
            }
            push_target(
                &mut out,
                GrantTarget {
                    path: dir.clone(),
                    kind: GrantKind::ByName,
                    rights: rights.read_execute,
                    inheritance: 0x3,
                    fatal: true,
                },
            );
        }
        if let Some(parent) = program.parent() {
            for anc in ancestors_of(parent) {
                push_target(
                    &mut out,
                    GrantTarget {
                        path: anc,
                        kind: GrantKind::ObjectOnly,
                        rights: rights.traverse,
                        inheritance: 0,
                        fatal: false,
                    },
                );
            }
            push_target(
                &mut out,
                GrantTarget {
                    path: parent.to_path_buf(),
                    kind: GrantKind::ObjectOnly,
                    rights: rights.traverse,
                    inheritance: 0,
                    fatal: false,
                },
            );
        }
        push_target(
            &mut out,
            GrantTarget {
                path: program.to_path_buf(),
                kind: GrantKind::ObjectOnly,
                rights: rights.read_execute,
                inheritance: 0,
                fatal: true,
            },
        );
        out
    }

    /// Byte length of the SID at the start of `sid` (revision,
    /// sub-authority count, 6-byte authority, then that many
    /// 4-byte sub-authorities), or `None` when the slice is too
    /// short to hold the SID it declares.
    pub(crate) fn sid_byte_len(sid: &[u8]) -> Option<usize> {
        let count = *sid.get(1)? as usize;
        let len = 8 + count * 4;
        if len <= sid.len() {
            Some(len)
        } else {
            None
        }
    }

    /// True when `ace` is a well-formed ACCESS_ALLOWED_ACE
    /// (`AceType` 0: type, flags, size and mask precede the SID)
    /// whose SID is exactly `sid`. Revocation removes only these:
    /// they are the only entries a launch adds, so no other
    /// trustee's access — and no deny or audit entry for the same
    /// SID that some other tool wrote — is touched.
    pub(crate) fn ace_is_allow_for_sid(ace: &[u8], sid: &[u8]) -> bool {
        if ace.len() < 8 || ace[0] != 0 {
            return false;
        }
        let ace_size = u16::from_le_bytes([ace[2], ace[3]]) as usize;
        if ace_size < 8 || ace_size > ace.len() {
            return false;
        }
        match sid_byte_len(&ace[8..ace_size]) {
            Some(len) => &ace[8..8 + len] == sid,
            None => false,
        }
    }

    /// File name of a live-launch registry entry:
    /// `<helper-pid>-<profile-name>.txt` in the registry
    /// directory. The pid is the helper's own, so the next launch
    /// can tell a still-running helper (entry names a live pid)
    /// from a killed one (entry names a dead pid) without asking
    /// the profile store anything.
    pub(crate) fn live_entry_file_name(helper_pid: u32, profile_name: &str) -> String {
        let clean: String = profile_name
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        format!("{helper_pid}-{clean}.txt")
    }

    /// Inverse of [`live_entry_file_name`]: `(helper pid, profile
    /// name)`, or `None` for a file that is not one of ours (the
    /// sweep leaves foreign files alone).
    pub(crate) fn parse_live_entry_file_name(file_name: &str) -> Option<(u32, String)> {
        let stem = file_name.strip_suffix(".txt")?;
        let (pid, profile) = stem.split_once('-')?;
        if profile.is_empty() {
            return None;
        }
        Some((pid.parse().ok()?, profile.to_string()))
    }

    /// Whether a registry entry found by the sweeping launch is
    /// stale. The sweeping launch sweeps before it registers its
    /// own entry, so an entry naming its own pid can only be a
    /// dead helper whose pid was reused by this process; an entry
    /// naming a live pid belongs to a helper still supervising a
    /// child and must never be swept.
    pub(crate) fn live_entry_is_stale(
        helper_pid: u32,
        sweeping_pid: u32,
        helper_alive: bool,
    ) -> bool {
        helper_pid == sweeping_pid || !helper_alive
    }

    /// Reverse of the temporary sibling name [`write_live_entry_at`]
    /// writes: `<entry-name>.tmp-<writer-pid>`. Returns the entry
    /// file name the temporary is meant to replace and the pid of
    /// the helper writing it. `None` for anything else (foreign
    /// files, and temporaries whose base is not one of our
    /// registry entries), so the sweep leaves those alone.
    pub(crate) fn parse_registry_temp_file_name(file_name: &str) -> Option<(String, u32)> {
        let (base, pid) = file_name.rsplit_once(".tmp-")?;
        let writer_pid: u32 = pid.parse().ok()?;
        parse_live_entry_file_name(base)?;
        Some((base.to_string(), writer_pid))
    }

    /// Whether a registry temporary found by the sweeping launch
    /// is stale. The writer still owning a live, unrenamed
    /// temporary may be mid-write, so only a dead writer's
    /// temporary — or one naming the sweeping process's own reused
    /// pid — is residue to sweep.
    pub(crate) fn registry_temp_is_stale(
        writer_pid: u32,
        sweeping_pid: u32,
        writer_alive: bool,
    ) -> bool {
        writer_pid == sweeping_pid || !writer_alive
    }

    /// One object a recorded launch granted, as stored in its
    /// registry entry (M3-48 fix round): the path plus the write
    /// kind used for it. Rights are not recorded: revocation
    /// removes every ALLOW entry for the dead SID whatever mask
    /// they carry.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub(crate) struct LiveEntryTarget {
        pub(crate) path: PathBuf,
        pub(crate) kind: GrantKind,
    }

    /// Contents of a registry entry file: the exact profile name
    /// on the first line (kept verbatim, so punctuation the file
    /// name sanitises survives), then one `B\t<path>` (by-name) or
    /// `O\t<path>` (object-only) line per granted object, in
    /// grant order, then the completeness trailer from
    /// [`append_live_entry_trailer`]. Win32 paths contain no
    /// control characters, so a tab separator and one path per
    /// line are unambiguous.
    pub(crate) fn format_live_entry(profile_name: &str, targets: &[LiveEntryTarget]) -> String {
        let mut out = String::from(profile_name);
        out.push('\n');
        let mut seen: Vec<&LiveEntryTarget> = Vec::new();
        for target in targets {
            if seen
                .iter()
                .any(|t| t.path == target.path && t.kind == target.kind)
            {
                continue;
            }
            seen.push(target);
            let tag = match target.kind {
                GrantKind::ByName => 'B',
                GrantKind::ObjectOnly => 'O',
            };
            out.push(tag);
            out.push('\t');
            out.push_str(&target.path.to_string_lossy());
            out.push('\n');
        }
        append_live_entry_trailer(&mut out);
        out
    }

    /// Inverse of [`format_live_entry`]: `(profile name, granted
    /// objects)`. A file with only the profile line (written by a
    /// helper predating recorded targets) yields an empty target
    /// list, which the sweep treats as legacy. The trailer line is
    /// ignored here; [`live_entry_is_complete`] validates it where
    /// an orphaned temporary would otherwise be promoted.
    pub(crate) fn parse_live_entry(contents: &str) -> (String, Vec<LiveEntryTarget>) {
        let mut lines = contents.lines();
        let profile = lines.next().unwrap_or_default().to_string();
        let mut targets = Vec::new();
        for line in lines {
            let (tag, path) = match line.split_once('\t') {
                Some(pair) => pair,
                None => continue,
            };
            let kind = match tag {
                "B" => GrantKind::ByName,
                "O" => GrantKind::ObjectOnly,
                _ => continue,
            };
            if !path.is_empty() {
                targets.push(LiveEntryTarget {
                    path: PathBuf::from(path),
                    kind,
                });
            }
        }
        (profile, targets)
    }

    /// FNV-1a-64 over a registry entry body: a stable corruption
    /// check (not a cryptographic MAC), matching the pattern used
    /// elsewhere in the workspace.
    fn live_entry_checksum(bytes: &[u8]) -> u64 {
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for byte in bytes {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        hash
    }

    /// Append the completeness trailer to an entry body: its byte
    /// length and FNV-1a-64 checksum. A helper killed mid-write
    /// leaves a temporary without a valid trailer; the temporary
    /// sweep never promotes such a file into the authoritative
    /// registry entry (M3-106 fix round).
    fn append_live_entry_trailer(body: &mut String) {
        let checksum = live_entry_checksum(body.as_bytes());
        body.push_str(&format!("E\t{}\t{checksum:016x}\n", body.len()));
    }

    /// Whether `contents` carries a completeness trailer matching
    /// its body. This is the explicit check the temporary sweep
    /// requires before promoting an orphaned temporary: truncated
    /// or corrupted files — including an empty prefix — fail.
    /// Legacy entries written before the trailer existed are not
    /// "complete" by this test even though [`parse_live_entry`]
    /// still reads them.
    pub(crate) fn live_entry_is_complete(contents: &str) -> bool {
        let Some(stripped) = contents.strip_suffix('\n') else {
            return false;
        };
        let Some(trailer_start) = stripped.rfind('\n').map(|i| i + 1) else {
            return false;
        };
        let trailer = &stripped[trailer_start..];
        let Some(rest) = trailer.strip_prefix("E\t") else {
            return false;
        };
        let Some((len_str, checksum_str)) = rest.split_once('\t') else {
            return false;
        };
        let Ok(declared_len) = len_str.parse::<usize>() else {
            return false;
        };
        if checksum_str.len() != 16 || !checksum_str.bytes().all(|b| b.is_ascii_hexdigit()) {
            return false;
        }
        let Ok(declared_checksum) = u64::from_str_radix(checksum_str, 16) else {
            return false;
        };
        let body = &contents[..trailer_start];
        declared_len == body.len() && declared_checksum == live_entry_checksum(body.as_bytes())
    }

    /// Whether `path` no longer exists on disk. A recorded grant
    /// on a deleted object needs no revocation — its entries died
    /// with the object, the same rule the revoke paths apply —
    /// and must not block retiring the dead launch forever:
    /// `RendererHost` deletes each renderer's scratch directory
    /// at teardown, so an entry recording it would otherwise be
    /// retained (and re-scanned) on every later launch (M3-48
    /// fix round 2). Anything but `NotFound` counts as present:
    /// only a proven absence covers.
    pub(crate) fn recorded_path_is_missing(path: &Path) -> bool {
        match std::fs::symlink_metadata(path) {
            Ok(_) => false,
            Err(e) => e.kind() == std::io::ErrorKind::NotFound,
        }
    }

    /// The revocations a sweeping launch should make for one dead
    /// launch, whether they cover everything the dead launch
    /// recorded, and the recorded objects that still block
    /// retirement (M3-48 fix round). The sweeping launch revokes
    /// only from objects it touches itself (same path in its own
    /// plan), using the dead launch's recorded write kind — the
    /// method that can actually remove a by-name grant's
    /// inherited copies below the object. Coverage is full only
    /// when every recorded object is touched and, for a recorded
    /// by-name grant, touched by-name (an object-only touch
    /// leaves the inherited copies below it, so the entry must be
    /// retained for a later by-name launch); a recorded object
    /// `missing` says no longer exists counts as covered without
    /// a revocation. The retained list is what the caller keeps
    /// in the dead launch's registry entry, so objects already
    /// covered stop costing work on later launches (the caller
    /// adds any target whose revocation then fails — see
    /// [`sweep_retained_after`]). Retaining
    /// the entry and profile until coverage is full is what
    /// keeps a disjoint launch from stranding the dead launch's
    /// grants on objects it never touched.
    pub(crate) fn sweep_plan(
        recorded: &[LiveEntryTarget],
        current: &[GrantTarget],
        missing: &dyn Fn(&Path) -> bool,
    ) -> (Vec<GrantTarget>, bool, Vec<LiveEntryTarget>) {
        let mut revoke: Vec<GrantTarget> = Vec::new();
        let mut retained: Vec<LiveEntryTarget> = Vec::new();
        let mut fully_covered = !recorded.is_empty();
        for rec in recorded {
            if missing(&rec.path) {
                // Deleted object: covered without a revocation,
                // and dropped from the retained record.
                continue;
            }
            let covering: Vec<&GrantTarget> =
                current.iter().filter(|t| t.path == rec.path).collect();
            if covering.is_empty() {
                fully_covered = false;
                retained.push(rec.clone());
                continue;
            }
            revoke.push(GrantTarget {
                path: rec.path.clone(),
                kind: rec.kind,
                rights: 0,
                inheritance: 0,
                fatal: false,
            });
            let covered = rec.kind == GrantKind::ObjectOnly
                || covering.iter().any(|t| t.kind == GrantKind::ByName);
            if !covered {
                fully_covered = false;
                retained.push(rec.clone());
            }
        }
        (revoke, fully_covered, retained)
    }

    /// Attempts for a registry-file operation that can lose a
    /// transient sharing race with another process (an indexer or
    /// scanner opening a freshly written file, or a concurrent
    /// sweep), and the backoff between them.
    pub(crate) const REGISTRY_RETRY_ATTEMPTS: u32 = 5;

    /// Retry `op` up to [`REGISTRY_RETRY_ATTEMPTS`] times with
    /// `backoff(attempt)` between failed attempts (M3-106). A
    /// `NotFound` is a definite absence rather than a sharing race,
    /// so it is returned at once and the caller decides what absence
    /// means; every other error is retried, and the last error is
    /// returned rather than swallowed when attempts run out.
    pub(crate) fn registry_retry<T>(
        mut op: impl FnMut() -> std::io::Result<T>,
        mut backoff: impl FnMut(u32),
    ) -> std::io::Result<T> {
        let mut attempt = 0u32;
        loop {
            match op() {
                Ok(value) => return Ok(value),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(e),
                Err(e) if attempt + 1 >= REGISTRY_RETRY_ATTEMPTS => return Err(e),
                Err(_) => {
                    backoff(attempt);
                    attempt += 1;
                }
            }
        }
    }

    /// Registry-file retry backoff: 10 ms doubling to 160 ms, plus
    /// a small per-process jitter so two helpers retrying the same
    /// file do not collide in lockstep.
    pub(crate) fn registry_backoff(attempt: u32) {
        let base = 10u64 << attempt.min(4);
        let jitter = u64::from(std::process::id() % 13);
        std::thread::sleep(std::time::Duration::from_millis(base + jitter));
    }

    /// Write one registry entry file at `path`: the exact profile
    /// name plus one line per recorded object, followed by the
    /// completeness trailer. The caller picks
    /// the path — a launch writes its own entry under its own pid,
    /// and a sweep rewrites a dead launch's entry in place at the
    /// dead helper's own file name, never under the sweeping
    /// helper's pid (M3-48 fix round 3: writing the retained
    /// record under the sweeper's pid left the dead entry's full
    /// record untouched and leaked a stray entry per sweep, so
    /// the backlog never drained).
    ///
    /// The write goes to a sibling temporary first and is renamed
    /// over the entry, so a crash or a concurrent sweep mid-write
    /// cannot leave a truncated entry behind: readers see either
    /// the old record in full or the new one. The temporary name
    /// does not end in `.txt`, so the sweep never mistakes it for
    /// a registry entry (it is handled only by the temporary
    /// sweep). `rename` replaces the destination atomically on
    /// Windows (and Unix); there is deliberately no
    /// remove-then-rename fallback (M3-106): deleting the entry
    /// first would leave a window with no record at all if the
    /// helper died between the two calls. Transient file-sharing
    /// failures are retried; the temporary is removed on a final
    /// failure.
    pub(crate) fn write_live_entry_at(
        path: &Path,
        profile_name: &str,
        targets: &[LiveEntryTarget],
    ) -> std::io::Result<()> {
        let contents = format_live_entry(profile_name, targets);
        let mut tmp_name = path.as_os_str().to_owned();
        tmp_name.push(format!(".tmp-{}", std::process::id()));
        let tmp = PathBuf::from(tmp_name);
        let result = registry_retry(
            || {
                std::fs::write(&tmp, &contents)?;
                std::fs::rename(&tmp, path)
            },
            registry_backoff,
        );
        if result.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        result
    }

    /// Name an incomplete stale temporary is moved to so later
    /// sweeps leave it alone while its bytes remain available for
    /// diagnosis (M3-106 fix round).
    pub(crate) fn quarantine_temp_file_name(temp_name: &str) -> String {
        format!("{temp_name}.invalid")
    }

    /// Sweep stale `<entry>.tmp-<writer-pid>` siblings in `dir`
    /// before registry entries are processed (M3-106 fix round).
    /// Processing temporaries first means a base entry retired
    /// later in the same sweep cannot be resurrected by a
    /// temporary that promotes after its deletion. A stale
    /// temporary whose base still exists is redundant and
    /// removed; an orphaned temporary is promoted only when its
    /// completeness trailer validates, and otherwise quarantined
    /// and reported. Returns the number of temporaries removed,
    /// promoted or quarantined.
    pub(crate) fn sweep_registry_temps(
        dir: &Path,
        sweeping_pid: u32,
        pid_alive: &dyn Fn(u32) -> bool,
        report: &mut dyn FnMut(String),
    ) -> u32 {
        let Ok(read) = std::fs::read_dir(dir) else {
            return 0;
        };
        let mut names: Vec<String> = read
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        let mut swept = 0u32;
        for name in names {
            let Some((base, writer_pid)) = parse_registry_temp_file_name(&name) else {
                continue;
            };
            if !registry_temp_is_stale(writer_pid, sweeping_pid, pid_alive(writer_pid)) {
                continue;
            }
            if sweep_stale_temp_file(dir, &name, &base, report) {
                swept += 1;
            }
        }
        swept
    }

    fn sweep_stale_temp_file(
        dir: &Path,
        name: &str,
        base: &str,
        report: &mut dyn FnMut(String),
    ) -> bool {
        let tmp_path = dir.join(name);
        let entry_path = dir.join(base);
        if entry_path.exists() {
            return match registry_retry(|| std::fs::remove_file(&tmp_path), registry_backoff) {
                Ok(()) => true,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
                Err(e) => {
                    report(format!(
                        "spiral-sandbox-winlaunch: stale registry temporary {name} could not be swept: {e}"
                    ));
                    false
                }
            };
        }
        let contents = match registry_retry(|| std::fs::read_to_string(&tmp_path), registry_backoff)
        {
            Ok(contents) => contents,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return false,
            Err(e) => {
                report(format!(
                    "spiral-sandbox-winlaunch: stale registry temporary {name} could not be read: {e}"
                ));
                return false;
            }
        };
        if live_entry_is_complete(&contents) {
            // A base may have appeared while the temporary was
            // read; it is redundant again.
            if entry_path.exists() {
                return match registry_retry(|| std::fs::remove_file(&tmp_path), registry_backoff) {
                    Ok(()) => true,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
                    Err(e) => {
                        report(format!(
                            "spiral-sandbox-winlaunch: stale registry temporary {name} could not be swept: {e}"
                        ));
                        false
                    }
                };
            }
            match registry_retry(|| std::fs::rename(&tmp_path, &entry_path), registry_backoff) {
                Ok(()) => true,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
                Err(e) => {
                    report(format!(
                        "spiral-sandbox-winlaunch: complete stale registry temporary {name} could not be promoted: {e}"
                    ));
                    false
                }
            }
        } else {
            let quarantine_name = quarantine_temp_file_name(name);
            let quarantine_path = dir.join(&quarantine_name);
            match registry_retry(
                || std::fs::rename(&tmp_path, &quarantine_path),
                registry_backoff,
            ) {
                Ok(()) => {
                    report(format!(
                        "spiral-sandbox-winlaunch: incomplete stale registry temporary {name} quarantined as {quarantine_name}"
                    ));
                    true
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
                Err(e) => {
                    report(format!(
                        "spiral-sandbox-winlaunch: incomplete stale registry temporary {name} could not be quarantined: {e}"
                    ));
                    false
                }
            }
        }
    }

    /// The retained record after a sweep that revoked some or all
    /// of [`sweep_plan`]'s revoke list (M3-48 fix round 3): a
    /// recorded object stays in the dead launch's entry when this
    /// launch did not cover it (`uncovered`, the retained list
    /// from the plan) or when its revocation failed (the matching
    /// entry of `revoke_ok` is false). Objects covered and
    /// successfully revoked drop out, so the record narrows
    /// monotonically; a failed revocation keeps only its own
    /// target for the next sweep instead of forcing the whole
    /// original record to be re-fought. `revoke_ok` is parallel
    /// to `revoke`.
    pub(crate) fn sweep_retained_after(
        recorded: &[LiveEntryTarget],
        uncovered: &[LiveEntryTarget],
        revoke: &[GrantTarget],
        revoke_ok: &[bool],
    ) -> Vec<LiveEntryTarget> {
        debug_assert_eq!(revoke.len(), revoke_ok.len());
        recorded
            .iter()
            .filter(|rec| {
                uncovered.contains(rec)
                    || revoke
                        .iter()
                        .zip(revoke_ok.iter())
                        .any(|(t, ok)| !ok && t.path == rec.path && t.kind == rec.kind)
            })
            .cloned()
            .collect()
    }

    /// Helper diagnostics held back until the readiness boundary
    /// (M3-48 fix round 4): the parent does not drain the
    /// helper's stderr pipe until the ready file appears, so a
    /// line written before then can block the helper inside the
    /// write once the pipe fills — a sweep over a large retained
    /// backlog traces and reports per target and would deadlock
    /// readiness outright. Lines pushed before the flush are
    /// held in order and returned by [`DiagnosticBuffer::flush`]
    /// for the caller to write after the ready file is
    /// published; lines pushed afterwards are returned at once
    /// for immediate emission. Nothing is dropped: the caller
    /// emits either the pushed line or every flushed line.
    pub(crate) struct DiagnosticBuffer {
        flushed: bool,
        lines: Vec<String>,
    }

    impl DiagnosticBuffer {
        pub(crate) const fn new() -> Self {
            Self {
                flushed: false,
                lines: Vec::new(),
            }
        }

        /// Queue `line`, returning it for immediate emission once
        /// the buffer has been flushed.
        pub(crate) fn push(&mut self, line: String) -> Option<String> {
            if self.flushed {
                Some(line)
            } else {
                self.lines.push(line);
                None
            }
        }

        /// Mark the buffer flushed and return every held line in
        /// order. A second flush returns nothing.
        pub(crate) fn flush(&mut self) -> Vec<String> {
            self.flushed = true;
            std::mem::take(&mut self.lines)
        }
    }
}

#[cfg(test)]
mod grant_logic_tests {
    use super::grant_logic::*;
    use std::path::{Path, PathBuf};

    fn fake_sid(sub_auths: &[u32]) -> Vec<u8> {
        let mut sid = vec![1u8, sub_auths.len() as u8, 0, 0, 0, 0, 0, 5];
        for sub in sub_auths {
            sid.extend_from_slice(&sub.to_le_bytes());
        }
        sid
    }

    fn allow_ace(sid: &[u8]) -> Vec<u8> {
        let mut ace = vec![0u8, 0u8];
        ace.extend_from_slice(&((8 + sid.len()) as u16).to_le_bytes());
        ace.extend_from_slice(&0x1f01ffu32.to_le_bytes());
        ace.extend_from_slice(sid);
        ace
    }

    #[test]
    fn ace_match_requires_allow_type_wellformed_size_and_equal_sid() {
        let sid = fake_sid(&[21, 1000, 2000, 3000, 4000]);
        let ace = allow_ace(&sid);
        assert!(ace_is_allow_for_sid(&ace, &sid));

        // A different SID (one sub-authority differs) is not ours.
        let other = fake_sid(&[21, 1000, 2000, 3000, 4001]);
        assert!(!ace_is_allow_for_sid(&ace, &other));

        // A deny ACE (type 1) for our SID is not ours to remove.
        let mut deny = ace.clone();
        deny[0] = 1;
        assert!(!ace_is_allow_for_sid(&deny, &sid));

        // Truncated and short buffers never match.
        assert!(!ace_is_allow_for_sid(&ace[..7], &sid));
        assert!(!ace_is_allow_for_sid(&ace[..ace.len() - 2], &sid));
        assert!(!ace_is_allow_for_sid(&[], &sid));

        // An ACE whose size field runs past the buffer is rejected
        // rather than read out of bounds.
        let mut lying = ace.clone();
        lying[2] = 0xff;
        lying[3] = 0xff;
        assert!(!ace_is_allow_for_sid(&lying, &sid));
    }

    #[test]
    fn sid_byte_len_follows_the_sub_authority_count() {
        let sid = fake_sid(&[21, 1, 2, 3]);
        assert_eq!(sid_byte_len(&sid), Some(8 + 4 * 4));
        // Trailing bytes past the declared SID are not part of it.
        let mut padded = sid.clone();
        padded.extend_from_slice(&[9, 9, 9]);
        assert_eq!(sid_byte_len(&padded), Some(24));
        assert_eq!(sid_byte_len(&sid[..20]), Some(24).filter(|n| *n <= 20));
        assert_eq!(sid_byte_len(&[]), None);
        assert_eq!(sid_byte_len(&[1]), None);
    }

    #[test]
    fn ancestors_stop_before_the_root() {
        let rel = ancestors_of(Path::new("a/b/c"));
        assert_eq!(rel, vec![PathBuf::from("a/b"), PathBuf::from("a")]);

        let abs = std::env::temp_dir().join("spiral-x").join("y");
        let chain = ancestors_of(&abs);
        assert_eq!(chain.first().unwrap(), &abs.parent().unwrap());
        for anc in &chain {
            // Every listed ancestor still has a parent; the root
            // itself (whose parent is `None`) is never listed.
            assert!(anc.parent().is_some(), "root listed: {anc:?}");
        }
    }

    #[test]
    fn grant_targets_mirror_the_launch_grants_in_order() {
        let rights = GrantRights {
            full: 100,
            read_execute: 200,
            traverse: 300,
        };
        let targets = grant_targets(
            &[PathBuf::from("w/root")],
            &[PathBuf::from("r/data")],
            Path::new("prog/bin/tool"),
            rights,
        );
        let shape: Vec<(&str, GrantKind, u32, u32, bool)> = targets
            .iter()
            .map(|t| {
                (
                    t.path.to_str().unwrap(),
                    t.kind,
                    t.rights,
                    t.inheritance,
                    t.fatal,
                )
            })
            .collect();
        assert_eq!(
            shape,
            vec![
                ("w", GrantKind::ObjectOnly, 300, 0, false),
                ("w/root", GrantKind::ByName, 100, 0x3, true),
                ("r", GrantKind::ObjectOnly, 300, 0, false),
                ("r/data", GrantKind::ByName, 200, 0x3, true),
                ("prog", GrantKind::ObjectOnly, 300, 0, false),
                ("prog/bin", GrantKind::ObjectOnly, 300, 0, false),
                ("prog/bin/tool", GrantKind::ObjectOnly, 200, 0, true),
            ]
        );
    }

    #[test]
    fn grant_targets_grant_shared_ancestors_once() {
        let rights = GrantRights {
            full: 100,
            read_execute: 200,
            traverse: 300,
        };
        // `a` is a writable root, an ancestor of the readable
        // root and of the program: its traverse grant appears
        // once, and the program's read+execute grant is not
        // confused with the readable root's by-name one.
        let targets = grant_targets(
            &[PathBuf::from("a")],
            &[PathBuf::from("a/b")],
            Path::new("a/b/tool"),
            rights,
        );
        let traverse_a = targets
            .iter()
            .filter(|t| {
                t.path.as_path() == Path::new("a")
                    && t.kind == GrantKind::ObjectOnly
                    && t.rights == 300
            })
            .count();
        assert_eq!(traverse_a, 1);
        assert!(targets.iter().any(|t| {
            t.path.as_path() == Path::new("a") && t.kind == GrantKind::ByName && t.fatal
        }));
        assert!(targets.iter().any(|t| {
            t.path.as_path() == Path::new("a/b/tool")
                && t.kind == GrantKind::ObjectOnly
                && t.rights == 200
        }));
    }

    #[test]
    fn live_entry_names_round_trip_and_reject_foreign_files() {
        let name = live_entry_file_name(4242, "spiral-browser-renderer-99-3");
        assert_eq!(name, "4242-spiral-browser-renderer-99-3.txt");
        assert_eq!(
            parse_live_entry_file_name(&name),
            Some((4242, "spiral-browser-renderer-99-3".to_string()))
        );
        // Path-hostile profile bytes are flattened, never kept.
        let dirty = live_entry_file_name(7, "a/b\\c:d");
        assert_eq!(dirty, "7-a_b_c_d.txt");
        assert_eq!(
            parse_live_entry_file_name(&dirty),
            Some((7, "a_b_c_d".into()))
        );

        assert_eq!(parse_live_entry_file_name("notes.txt"), None);
        assert_eq!(parse_live_entry_file_name("12-.txt"), None);
        assert_eq!(parse_live_entry_file_name("abc-def.txt"), None);
        assert_eq!(parse_live_entry_file_name("12-def.dat"), None);
    }

    #[test]
    fn stale_decision_spares_live_helpers_only() {
        // Another helper still running: never stale.
        assert!(!live_entry_is_stale(10, 20, true));
        // Another helper gone: stale.
        assert!(live_entry_is_stale(10, 20, false));
        // Own pid (reused after a dead helper): stale even though
        // this process is, tautologically, alive.
        assert!(live_entry_is_stale(20, 20, true));
        assert!(live_entry_is_stale(20, 20, false));
    }

    #[test]
    fn registry_temp_names_round_trip_and_reject_foreign_files() {
        let entry = live_entry_file_name(4242, "spiral-browser-renderer-7-3");
        let temp = format!("{entry}.tmp-99");
        assert_eq!(
            parse_registry_temp_file_name(&temp),
            Some((entry.clone(), 99))
        );
        // Foreign files and non-numeric writer pids are left alone,
        // as are temporaries whose base is not one of our entries.
        assert_eq!(parse_registry_temp_file_name("notes.txt.tmp-99"), None);
        assert_eq!(parse_registry_temp_file_name("12-.txt.tmp-99"), None);
        assert_eq!(
            parse_registry_temp_file_name(&format!("{entry}.tmp-x")),
            None
        );
        assert_eq!(parse_registry_temp_file_name(&temp[..temp.len() - 2]), None);

        // Only a dead writer's temporary (or one naming this
        // sweeping process's own reused pid) is stale; a live
        // writer may be mid-write.
        assert!(registry_temp_is_stale(99, 5, false));
        assert!(registry_temp_is_stale(5, 5, true));
        assert!(registry_temp_is_stale(5, 5, false));
        assert!(!registry_temp_is_stale(99, 5, true));
    }

    #[test]
    fn registry_retry_retries_transient_failures_but_not_not_found() {
        use std::io::{Error, ErrorKind};
        use std::sync::atomic::{AtomicU32, Ordering};

        // Two transient sharing failures, then success: three calls.
        let calls = AtomicU32::new(0);
        let result = registry_retry(
            || {
                let n = calls.fetch_add(1, Ordering::SeqCst);
                if n < 2 {
                    Err(Error::new(ErrorKind::PermissionDenied, "busy"))
                } else {
                    Ok("done")
                }
            },
            |_| {},
        );
        assert_eq!(result.unwrap(), "done");
        assert_eq!(calls.load(Ordering::SeqCst), 3);

        // NotFound is the caller's signal (absence), so it is
        // returned after one call without retrying.
        let calls = AtomicU32::new(0);
        let result: std::io::Result<()> = registry_retry(
            || {
                calls.fetch_add(1, Ordering::SeqCst);
                Err(Error::new(ErrorKind::NotFound, "gone"))
            },
            |_| {},
        );
        assert!(result.is_err());
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // Persistent transient failure stops at the attempt cap
        // and returns the last error rather than hiding it.
        let calls = AtomicU32::new(0);
        let result: std::io::Result<()> = registry_retry(
            || {
                calls.fetch_add(1, Ordering::SeqCst);
                Err(Error::new(ErrorKind::PermissionDenied, "busy"))
            },
            |_| {},
        );
        assert!(result.is_err());
        assert_eq!(calls.load(Ordering::SeqCst), REGISTRY_RETRY_ATTEMPTS);
    }

    fn live_target(path: &str, kind: GrantKind) -> LiveEntryTarget {
        LiveEntryTarget {
            path: PathBuf::from(path),
            kind,
        }
    }

    #[test]
    fn live_entry_contents_keep_the_exact_profile_and_targets() {
        // Punctuation the file name sanitises (a dot, a colon)
        // survives verbatim on the first line.
        let targets = vec![
            live_target("w/root", GrantKind::ByName),
            live_target("w", GrantKind::ObjectOnly),
            // A repeated (path, kind) is stored once.
            live_target("w/root", GrantKind::ByName),
        ];
        let contents = format_live_entry("spiral.renderer:1", &targets);
        assert!(live_entry_is_complete(&contents));
        let (profile, parsed) = parse_live_entry(&contents);
        assert_eq!(profile, "spiral.renderer:1");
        assert_eq!(
            parsed,
            vec![
                live_target("w/root", GrantKind::ByName),
                live_target("w", GrantKind::ObjectOnly),
            ]
        );
        // A profile-only file (legacy helper) parses to no targets.
        assert_eq!(
            parse_live_entry("spiral.renderer:1\n"),
            ("spiral.renderer:1".to_string(), Vec::new())
        );
        assert_eq!(parse_live_entry(""), (String::new(), Vec::new()));
        assert!(!live_entry_is_complete("spiral.renderer:1\n"));
        assert!(!live_entry_is_complete(""));

        // Truncating or corrupting the body breaks the trailer;
        // removing the trailer altogether is incomplete too.
        assert!(!live_entry_is_complete(&contents[..contents.len() - 1]));
        let trailer_start = contents[..contents.len() - 1].rfind('\n').unwrap() + 1;
        assert!(!live_entry_is_complete(&contents[..trailer_start]));
        let cut = contents.find("w/root").unwrap() + 2;
        assert!(!live_entry_is_complete(&contents[..cut]));
        let mut corrupted = contents.clone().into_bytes();
        let path_byte = contents.find("w/root").unwrap();
        corrupted[path_byte] ^= 1;
        let corrupted = String::from_utf8(corrupted).unwrap();
        assert!(!live_entry_is_complete(&corrupted));
    }

    #[test]
    fn sweep_removes_stale_temp_before_retiring_its_base_entry() {
        let dir = std::env::temp_dir().join(format!(
            "spiral-winlaunch-sweep-temp-order-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let base = live_entry_file_name(4242, "spiral.browser-renderer-1");
        let temp = format!("{base}.tmp-99");
        let base_path = dir.join(&base);
        let temp_path = dir.join(&temp);
        let recorded = vec![live_target("w/root", GrantKind::ByName)];
        write_live_entry_at(&base_path, "spiral.browser-renderer-1", &recorded).unwrap();
        std::fs::write(
            &temp_path,
            format_live_entry("spiral.browser-renderer-1", &recorded),
        )
        .unwrap();
        let mut reports = Vec::new();
        let mut report = |line: String| reports.push(line);
        let swept = sweep_registry_temps(&dir, 5, &|_| false, &mut report);
        assert_eq!(swept, 1);
        assert!(
            !temp_path.exists(),
            "stale temp beside its base must be removed, not kept for promotion"
        );
        assert!(base_path.exists());
        // The entry sweep retires the base later in the same launch;
        // the already-swept temporary cannot resurrect it.
        std::fs::remove_file(&base_path).unwrap();
        assert_eq!(sweep_registry_temps(&dir, 5, &|_| false, &mut report), 0);
        assert!(!base_path.exists());
        drop(report);
        assert!(reports.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sweep_promotes_only_complete_orphan_temps_and_quarantines_truncated_ones() {
        let dir = std::env::temp_dir().join(format!(
            "spiral-winlaunch-sweep-temp-orphan-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let recorded = vec![live_target("w/root", GrantKind::ByName)];
        let mut reports = Vec::new();

        // A complete orphan temporary is promoted to its entry name
        // for the entry phase to sweep.
        let complete_base = live_entry_file_name(4343, "spiral.browser-renderer-2");
        let complete_temp = format!("{complete_base}.tmp-99");
        let complete_contents = format_live_entry("spiral.browser-renderer-2", &recorded);
        std::fs::write(dir.join(&complete_temp), &complete_contents).unwrap();
        assert_eq!(
            sweep_registry_temps(&dir, 5, &|_| false, &mut |line| reports.push(line)),
            1
        );
        assert!(!dir.join(&complete_temp).exists());
        let promoted = dir.join(&complete_base);
        assert_eq!(
            std::fs::read_to_string(&promoted).unwrap(),
            complete_contents
        );

        // A truncated orphan temporary is never promoted: it is
        // quarantined under a non-registry name and reported.
        let truncated_base = live_entry_file_name(4444, "spiral.browser-renderer-3");
        let truncated_temp = format!("{truncated_base}.tmp-98");
        let truncated_path = dir.join(&truncated_temp);
        let full = format_live_entry("spiral.browser-renderer-3", &recorded);
        let cut = full.find("w/root").unwrap() + 2;
        std::fs::write(&truncated_path, &full[..cut]).unwrap();
        assert_eq!(
            sweep_registry_temps(&dir, 5, &|_| false, &mut |line| reports.push(line)),
            1
        );
        assert!(!dir.join(&truncated_base).exists());
        assert!(!truncated_path.exists());
        let quarantined = dir.join(quarantine_temp_file_name(&truncated_temp));
        assert_eq!(std::fs::read_to_string(&quarantined).unwrap(), &full[..cut]);
        assert_eq!(reports.len(), 1);
        assert!(reports[0].contains("quarantined"));

        // An empty prefix is incomplete too: quarantined rather than
        // promoted into an entry that would be retained forever.
        let empty_base = live_entry_file_name(4545, "spiral.browser-renderer-4");
        let empty_temp = format!("{empty_base}.tmp-97");
        std::fs::write(dir.join(&empty_temp), "").unwrap();
        assert_eq!(
            sweep_registry_temps(&dir, 5, &|_| false, &mut |line| reports.push(line)),
            1
        );
        assert!(!dir.join(&empty_base).exists());
        assert!(!dir.join(&empty_temp).exists());
        assert!(dir.join(quarantine_temp_file_name(&empty_temp)).exists());
        assert_eq!(reports.len(), 2);

        // A later sweep leaves the promoted entry and quarantined
        // files alone.
        assert_eq!(
            sweep_registry_temps(&dir, 5, &|_| false, &mut |line| reports.push(line)),
            0
        );
        assert!(promoted.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sweep_plan_touches_only_shared_objects_and_reports_coverage() {
        let recorded = vec![
            live_target("w/root", GrantKind::ByName),
            live_target("w", GrantKind::ObjectOnly),
        ];
        let dummy = |path: &str, kind: GrantKind| GrantTarget {
            path: PathBuf::from(path),
            kind,
            rights: 0,
            inheritance: 0,
            fatal: false,
        };
        let nothing_missing = |_path: &Path| false;
        // Disjoint launch: nothing revoked, everything retained.
        let (revoke, fully, retained) = sweep_plan(
            &recorded,
            &[dummy("elsewhere", GrantKind::ByName)],
            &nothing_missing,
        );
        assert!(revoke.is_empty());
        assert!(!fully);
        assert_eq!(retained, recorded);
        // Object-only touch on the recorded root removes its own
        // entry but cannot refresh the copies below it: revoked
        // (with the recorded kind) yet not fully covered, and the
        // by-name root stays in the retained record.
        let (revoke, fully, retained) = sweep_plan(
            &recorded,
            &[
                dummy("w/root", GrantKind::ObjectOnly),
                dummy("w", GrantKind::ObjectOnly),
            ],
            &nothing_missing,
        );
        assert_eq!(revoke.len(), 2);
        assert_eq!(revoke[0].kind, GrantKind::ByName);
        assert!(!fully);
        assert_eq!(retained, vec![live_target("w/root", GrantKind::ByName)]);
        // By-name touch on both: fully covered, nothing retained.
        let (revoke, fully, retained) = sweep_plan(
            &recorded,
            &[
                dummy("w/root", GrantKind::ByName),
                dummy("w", GrantKind::ObjectOnly),
            ],
            &nothing_missing,
        );
        assert_eq!(revoke.len(), 2);
        assert!(fully);
        assert!(retained.is_empty());
        // No recorded targets is never "fully covered" (legacy
        // entries are retained by the caller, never retired on
        // the strength of a disjoint sweep).
        let (revoke, fully, retained) =
            sweep_plan(&[], &[dummy("w", GrantKind::ObjectOnly)], &nothing_missing);
        assert!(revoke.is_empty());
        assert!(!fully);
        assert!(retained.is_empty());
    }

    #[test]
    fn sweep_plan_treats_deleted_recorded_paths_as_covered() {
        // `RendererHost` deletes each renderer's scratch root at
        // teardown, after killing the helper: the entry's
        // recorded root no longer exists, so the sweep must not
        // retain the profile and entry forever (M3-48 fix round
        // 2). A recorded path the missing predicate reports gone
        // is covered without a revocation and dropped from the
        // retained record, leaving the rest of the plan intact.
        let recorded = vec![
            live_target("scratch/gone-root", GrantKind::ByName),
            live_target("w/root", GrantKind::ByName),
            live_target("w", GrantKind::ObjectOnly),
        ];
        let dummy = |path: &str, kind: GrantKind| GrantTarget {
            path: PathBuf::from(path),
            kind,
            rights: 0,
            inheritance: 0,
            fatal: false,
        };
        let gone = |path: &Path| path == Path::new("scratch/gone-root");
        let (revoke, fully, retained) = sweep_plan(
            &recorded,
            &[
                dummy("w/root", GrantKind::ByName),
                dummy("w", GrantKind::ObjectOnly),
            ],
            &gone,
        );
        assert_eq!(revoke.len(), 2);
        assert!(fully);
        assert!(retained.is_empty());
        // A disjoint live launch still does not strand the
        // surviving recorded objects: covered gone path drops
        // out, the rest are retained.
        let (revoke, fully, retained) =
            sweep_plan(&recorded, &[dummy("elsewhere", GrantKind::ByName)], &gone);
        assert!(revoke.is_empty());
        assert!(!fully);
        assert_eq!(
            retained,
            vec![
                live_target("w/root", GrantKind::ByName),
                live_target("w", GrantKind::ObjectOnly),
            ]
        );
        // The on-disk predicate itself: a path under a fresh
        // temp directory that was created and removed is
        // missing; a live one is not.
        let dir = std::env::temp_dir().join(format!(
            "spiral-winlaunch-sweep-missing-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("gone")).unwrap();
        assert!(!recorded_path_is_missing(&dir.join("gone")));
        std::fs::remove_dir_all(dir.join("gone")).unwrap();
        assert!(recorded_path_is_missing(&dir.join("gone")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sweep_partial_failure_keeps_failed_target_in_dead_entry() {
        // Partial sweep (M3-48 fix round 3): one shared target
        // revokes, one fails. The record written back — in place,
        // at the dead helper's own file name — must keep the
        // failed target and drop the revoked one, and must not
        // appear under the sweeping helper's pid.
        let recorded = vec![
            live_target("w/root", GrantKind::ByName),
            live_target("w", GrantKind::ObjectOnly),
        ];
        let dummy = |path: &str, kind: GrantKind| GrantTarget {
            path: PathBuf::from(path),
            kind,
            rights: 0,
            inheritance: 0,
            fatal: false,
        };
        let nothing_missing = |_path: &Path| false;
        let (revoke, fully, uncovered) = sweep_plan(
            &recorded,
            &[
                dummy("w/root", GrantKind::ByName),
                dummy("w", GrantKind::ObjectOnly),
            ],
            &nothing_missing,
        );
        assert!(fully);
        assert!(uncovered.is_empty());
        // The by-name root revokes; the ancestor revocation fails.
        let kept = sweep_retained_after(&recorded, &uncovered, &revoke, &[true, false]);
        assert_eq!(kept, vec![live_target("w", GrantKind::ObjectOnly)]);
        // Every revocation succeeding drops both.
        assert!(sweep_retained_after(&recorded, &uncovered, &revoke, &[true, true]).is_empty());
        // A failed revocation also keeps its target when the rest
        // stayed uncovered (object-only touch on the by-name
        // root): uncovered and failed targets both survive, in
        // recorded order, without duplicates.
        let (revoke2, _, uncovered2) = sweep_plan(
            &recorded,
            &[
                dummy("w/root", GrantKind::ObjectOnly),
                dummy("w", GrantKind::ObjectOnly),
            ],
            &nothing_missing,
        );
        let kept2 = sweep_retained_after(&recorded, &uncovered2, &revoke2, &[false, false]);
        assert_eq!(kept2, recorded);

        // The rewrite lands at the dead helper's file name: the
        // directory holds exactly that one entry afterwards, its
        // contents are the narrowed record, and no entry named
        // for a sweeping helper's pid was created.
        let dir = std::env::temp_dir().join(format!(
            "spiral-winlaunch-sweep-partial-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let dead_name = live_entry_file_name(4242, "spiral.browser-renderer-1");
        let dead_path = dir.join(&dead_name);
        write_live_entry_at(&dead_path, "spiral.browser-renderer-1", &recorded).unwrap();
        write_live_entry_at(&dead_path, "spiral.browser-renderer-1", &kept).unwrap();
        let names: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec![dead_name]);
        let (profile, parsed) = parse_live_entry(&std::fs::read_to_string(&dead_path).unwrap());
        assert_eq!(profile, "spiral.browser-renderer-1");
        assert_eq!(parsed, vec![live_target("w", GrantKind::ObjectOnly)]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn diagnostic_buffer_holds_lines_until_the_flush() {
        // Before the readiness boundary every line is held, in
        // order, and nothing is returned for immediate emission:
        // writing any of them to the unread stderr pipe could
        // block the helper past the parent's ready deadline.
        let mut buffer = DiagnosticBuffer::new();
        assert_eq!(buffer.push("one".to_string()), None);
        assert_eq!(buffer.push("two".to_string()), None);
        assert_eq!(buffer.flush(), vec!["one".to_string(), "two".to_string()]);
        // After the flush lines come straight back for emission,
        // and a second flush has nothing left to give.
        assert_eq!(buffer.push("three".to_string()), Some("three".to_string()));
        assert!(buffer.flush().is_empty());
    }
}

#[cfg(windows)]
mod win {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStrExt;
    use std::path::{Path, PathBuf};
    use std::process::ExitCode;

    use crate::grant_logic::{
        ace_is_allow_for_sid, grant_targets, live_entry_file_name, live_entry_is_stale,
        parse_live_entry, parse_live_entry_file_name, recorded_path_is_missing, registry_backoff,
        registry_retry, sweep_plan, sweep_registry_temps, sweep_retained_after,
        write_live_entry_at, DiagnosticBuffer, GrantKind, GrantRights, GrantTarget,
        LiveEntryTarget,
    };
    use windows::Win32::Foundation::{CloseHandle, HANDLE, HLOCAL, LUID};
    use windows::Win32::Security::Authorization::{
        GetNamedSecurityInfoW, GetSecurityInfo, SetEntriesInAclW, SetNamedSecurityInfoW,
        EXPLICIT_ACCESS_W, NO_MULTIPLE_TRUSTEE, SET_ACCESS, SE_FILE_OBJECT, SE_KERNEL_OBJECT,
        TRUSTEE_IS_SID, TRUSTEE_IS_USER, TRUSTEE_W,
    };
    use windows::Win32::Security::Isolation::{
        CreateAppContainerProfile, DeleteAppContainerProfile,
        DeriveAppContainerSidFromAppContainerName,
    };
    use windows::Win32::Security::{
        CreateRestrictedToken, CreateWellKnownSid, GetSecurityDescriptorControl,
        InitializeSecurityDescriptor, LookupPrivilegeValueW, SetKernelObjectSecurity,
        SetSecurityDescriptorControl, SetSecurityDescriptorDacl, WinCapabilityInternetClientSid,
        WinCapabilityPrivateNetworkClientServerSid, ACE_FLAGS, ACL, DACL_SECURITY_INFORMATION,
        DISABLE_MAX_PRIVILEGE, LUA_TOKEN, LUID_AND_ATTRIBUTES, PSECURITY_DESCRIPTOR, PSID,
        SECURITY_CAPABILITIES, SECURITY_DESCRIPTOR, SECURITY_DESCRIPTOR_CONTROL,
        SE_DACL_AUTO_INHERITED, SE_DACL_AUTO_INHERIT_REQ, SE_DACL_PROTECTED, SID_AND_ATTRIBUTES,
        TOKEN_ASSIGN_PRIMARY, TOKEN_DUPLICATE, TOKEN_PRIVILEGES_ATTRIBUTES, TOKEN_QUERY,
    };

    // NOTE: `windows` 0.62 has no CreateAppContainerToken wrapper,
    // this SDK's advapi32.lib does not export the symbol (LNK2019,
    // probe log), and there is no kernelbase.lib in the SDK either
    // (LNK1181). The export lives in kernelbase.dll at runtime
    // (dumpbin-verified), so resolve it dynamically below.
    type CreateAppContainerTokenFn = unsafe extern "system" fn(
        HANDLE,
        *const SECURITY_CAPABILITIES,
        *mut HANDLE,
    ) -> windows::core::BOOL;

    unsafe fn create_app_container_token(
        existing: HANDLE,
        caps: &SECURITY_CAPABILITIES,
        out: *mut HANDLE,
    ) -> WinResult<()> {
        use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
        let dll_wide = wide(std::ffi::OsStr::new("kernelbase.dll"));
        let hmod = LoadLibraryW(PCWSTR(dll_wide.as_ptr()))
            .map_err(|e| format!("LoadLibraryW(kernelbase.dll): {e}"))?;
        let proc_name = b"CreateAppContainerToken\0";
        let addr = GetProcAddress(hmod, windows::core::PCSTR(proc_name.as_ptr()))
            .ok_or("GetProcAddress(CreateAppContainerToken) returned null")?;
        let func: CreateAppContainerTokenFn = std::mem::transmute(addr);
        if func(existing, caps, out).as_bool() {
            Ok(())
        } else {
            Err(format!(
                "CreateAppContainerToken failed (os error {})",
                windows::Win32::Foundation::GetLastError().0
            ))
        }
    }
    use windows::core::{PCWSTR, PWSTR};
    use windows::Win32::Foundation::DuplicateHandle;
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, FILE_ALL_ACCESS, FILE_FLAG_BACKUP_SEMANTICS, FILE_GENERIC_EXECUTE,
        FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_SHARE_DELETE, FILE_SHARE_READ,
        FILE_SHARE_WRITE, FILE_TRAVERSE, OPEN_EXISTING, READ_CONTROL, WRITE_DAC,
    };
    use windows::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, JOBOBJECT_BASIC_LIMIT_INFORMATION,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT, JOB_OBJECT_LIMIT_ACTIVE_PROCESS,
        JOB_OBJECT_LIMIT_BREAKAWAY_OK, JOB_OBJECT_LIMIT_JOB_MEMORY,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };
    use windows::Win32::System::Threading::{
        CreateMutexW, GetCurrentProcess, OpenProcess, OpenProcessToken, ReleaseMutex,
        PROCESS_DUP_HANDLE, PROCESS_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Mode {
        JobOnly,
        AppContainer,
    }

    #[derive(Debug, Clone)]
    struct Config {
        ready_file: PathBuf,
        mode: Mode,
        appcontainer_name: String,
        network_internet: bool,
        max_processes: Option<u32>,
        kill_on_close: bool,
        breakaway_ok: bool,
        job_memory_bytes: Option<u64>,
        disabled_privileges: Vec<String>,
        writable_dirs: Vec<PathBuf>,
        readable_dirs: Vec<PathBuf>,
        grant_pipe_handles: Vec<u64>,
        grant_pipe_owner_pid: Option<u32>,
        cwd: Option<PathBuf>,
        program: OsString,
        program_args: Vec<OsString>,
    }

    fn parse_args() -> Result<Config, String> {
        let argv: Vec<OsString> = std::env::args_os().skip(1).collect();
        let mut ready_file: Option<PathBuf> = None;
        let mut mode = Mode::JobOnly;
        let mut appcontainer_name = String::from("spiral-browser-renderer");
        let mut network_internet = false;
        let mut max_processes: Option<u32> = None;
        let mut kill_on_close = true;
        let mut breakaway_ok = false;
        let mut job_memory_bytes: Option<u64> = None;
        let mut disabled_privileges: Vec<String> = Vec::new();
        let mut writable_dirs: Vec<PathBuf> = Vec::new();
        let mut readable_dirs: Vec<PathBuf> = Vec::new();
        let mut grant_pipe_handles: Vec<u64> = Vec::new();
        let mut grant_pipe_owner_pid: Option<u32> = None;
        let mut cwd: Option<PathBuf> = None;
        let mut i = 0;
        let value = |argv: &[OsString], i: &mut usize, flag: &str| -> Result<OsString, String> {
            let v = argv
                .get(*i + 1)
                .ok_or_else(|| format!("{flag} requires a value"))?;
            *i += 1;
            Ok(v.clone())
        };
        while i < argv.len() {
            let flag = argv[i].to_string_lossy().into_owned();
            match flag.as_str() {
                "--ready-file" => {
                    ready_file = Some(PathBuf::from(value(&argv, &mut i, "--ready-file")?))
                }
                "--mode" => {
                    let v = value(&argv, &mut i, "--mode")?;
                    mode = match v.to_string_lossy().as_ref() {
                        "jobonly" => Mode::JobOnly,
                        "appcontainer" => Mode::AppContainer,
                        other => return Err(format!("unknown --mode {other:?}")),
                    };
                }
                "--appcontainer-name" => {
                    appcontainer_name = value(&argv, &mut i, "--appcontainer-name")?
                        .to_string_lossy()
                        .into_owned();
                }
                "--network-capability" => {
                    let v = value(&argv, &mut i, "--network-capability")?;
                    network_internet = match v.to_string_lossy().as_ref() {
                        "none" => false,
                        "internet" => true,
                        other => return Err(format!("unknown --network-capability {other:?}")),
                    };
                }
                "--max-processes" => {
                    let v = value(&argv, &mut i, "--max-processes")?;
                    let s = v.to_string_lossy();
                    max_processes = if s == "none" {
                        None
                    } else {
                        Some(
                            s.parse::<u32>()
                                .map_err(|_| format!("bad --max-processes {s:?}"))?,
                        )
                    };
                }
                "--kill-on-close" => {
                    let v = value(&argv, &mut i, "--kill-on-close")?;
                    kill_on_close = match v.to_string_lossy().as_ref() {
                        "1" => true,
                        "0" => false,
                        other => {
                            return Err(format!("bad --kill-on-close {other:?} (expected 0 or 1)"))
                        }
                    };
                }
                "--breakaway-ok" => {
                    let v = value(&argv, &mut i, "--breakaway-ok")?;
                    breakaway_ok = match v.to_string_lossy().as_ref() {
                        "1" => true,
                        "0" => false,
                        other => {
                            return Err(format!("bad --breakaway-ok {other:?} (expected 0 or 1)"))
                        }
                    };
                }
                "--job-memory" => {
                    let v = value(&argv, &mut i, "--job-memory")?;
                    job_memory_bytes = Some(
                        v.to_string_lossy()
                            .parse::<u64>()
                            .map_err(|_| "bad --job-memory".to_string())?,
                    );
                }
                "--disable-privilege" => {
                    disabled_privileges.push(
                        value(&argv, &mut i, "--disable-privilege")?
                            .to_string_lossy()
                            .into_owned(),
                    );
                }
                "--writable" => {
                    writable_dirs.push(PathBuf::from(value(&argv, &mut i, "--writable")?));
                }
                "--readable" => {
                    readable_dirs.push(PathBuf::from(value(&argv, &mut i, "--readable")?));
                }
                "--grant-pipe-handle" => {
                    let v = value(&argv, &mut i, "--grant-pipe-handle")?;
                    let s = v.to_string_lossy();
                    grant_pipe_handles.push(
                        s.parse::<u64>()
                            .map_err(|_| format!("bad --grant-pipe-handle {s:?}"))?,
                    );
                }
                "--grant-pipe-owner-pid" => {
                    let v = value(&argv, &mut i, "--grant-pipe-owner-pid")?;
                    let s = v.to_string_lossy();
                    grant_pipe_owner_pid = Some(
                        s.parse::<u32>()
                            .map_err(|_| format!("bad --grant-pipe-owner-pid {s:?}"))?,
                    );
                }
                "--cwd" => cwd = Some(PathBuf::from(value(&argv, &mut i, "--cwd")?)),
                "--" => {
                    let program = argv
                        .get(i + 1)
                        .cloned()
                        .ok_or("-- requires a program path")?;
                    let program_args = argv.get(i + 2..).unwrap_or(&[]).to_vec();
                    return Ok(Config {
                        ready_file: ready_file.ok_or("--ready-file is required")?,
                        mode,
                        appcontainer_name,
                        network_internet,
                        max_processes,
                        kill_on_close,
                        breakaway_ok,
                        job_memory_bytes,
                        disabled_privileges,
                        writable_dirs,
                        readable_dirs,
                        grant_pipe_handles,
                        grant_pipe_owner_pid,
                        cwd,
                        program,
                        program_args,
                    });
                }
                other => return Err(format!("unknown argument: {other}")),
            }
            i += 1;
        }
        Err("missing `-- <program>`".to_string())
    }

    /// Helper diagnostics awaiting the readiness boundary
    /// (M3-48 fix round 4): see [`DiagnosticBuffer`]. Every
    /// `trace` line and every report routed through
    /// `report_line` lands here first; `flush_diagnostics`
    /// emits the backlog only after the ready file is
    /// published, when the parent has started draining stderr
    /// (or, on the `ERR` path, reads it after killing us).
    static DIAGNOSTICS: std::sync::Mutex<DiagnosticBuffer> =
        std::sync::Mutex::new(DiagnosticBuffer::new());

    fn emit_line(line: String) {
        let immediate = {
            let mut buffer = match DIAGNOSTICS.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            buffer.push(line)
        };
        if let Some(line) = immediate {
            eprintln!("{line}");
        }
    }

    /// Report a diagnostic the caller must not lose: held in
    /// the diagnostic buffer until readiness, emitted at once
    /// afterwards. Routing through the buffer is what keeps a
    /// backlog of per-target failures (the sweep, the grant
    /// loop) from filling the unread stderr pipe before the
    /// ready file exists.
    fn report_line(message: String) {
        emit_line(message);
    }

    /// Publish every held diagnostic and switch the buffer to
    /// immediate emission. Called only after the ready file
    /// has been written (`OK` in `spawn_suspended`, `ERR` in
    /// `fail`), never before.
    fn flush_diagnostics() {
        let lines = {
            let mut buffer = match DIAGNOSTICS.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            buffer.flush()
        };
        for line in lines {
            eprintln!("{line}");
        }
    }

    fn trace(message: &str) {
        if std::env::var_os("SPIRAL_WINLAUNCH_DEBUG").is_some() {
            // Elapsed time is stamped here because the parent
            // forwards this pipe only once the child is running.
            // The stamped line is buffered until readiness
            // (fix round 4): emitting it now could block inside
            // the write on the unread pipe.
            static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
            let elapsed = START.get_or_init(std::time::Instant::now).elapsed();
            emit_line(format!(
                "spiral-sandbox-winlaunch[trace] +{}ms: {message}",
                elapsed.as_millis()
            ));
        }
    }

    fn write_ready(cfg: &Config, content: &str) -> Result<(), String> {
        let tmp = cfg
            .ready_file
            .with_extension(format!("tmp-{}", std::process::id()));
        std::fs::write(&tmp, content)
            .map_err(|e| format!("writing ready file {}: {e}", tmp.display()))?;
        std::fs::rename(&tmp, &cfg.ready_file)
            .map_err(|e| format!("publishing ready file {}: {e}", cfg.ready_file.display()))
    }

    fn fail(cfg: &Config, message: String) -> ExitCode {
        // Publish the outcome before flushing held diagnostics:
        // the parent learns of the failure from the ready file
        // (and reads stderr after stopping this helper), so a
        // large held backlog cannot block the helper on the
        // unread pipe before the failure is even signalled
        // (M3-48 fix round 4).
        let _ = write_ready(cfg, &format!("ERR {message}\n"));
        flush_diagnostics();
        eprintln!("spiral-sandbox-winlaunch: {message}");
        ExitCode::from(2)
    }

    fn wide(s: &std::ffi::OsStr) -> Vec<u16> {
        s.encode_wide().chain(std::iter::once(0)).collect()
    }

    fn quote_arg(arg: &OsString) -> String {
        let s = arg.to_string_lossy().into_owned();
        if !s.is_empty() && !s.contains([' ', '\t', '"']) {
            return s;
        }
        // Standard Windows command-line quoting.
        let mut out = String::with_capacity(s.len() + 2);
        out.push('"');
        let mut backslashes = 0usize;
        for ch in s.chars() {
            match ch {
                '\\' => backslashes += 1,
                '"' => {
                    for _ in 0..backslashes * 2 {
                        out.push('\\');
                    }
                    backslashes = 0;
                    out.push('\\');
                    out.push('"');
                }
                _ => {
                    for _ in 0..backslashes {
                        out.push('\\');
                    }
                    backslashes = 0;
                    out.push(ch);
                }
            }
        }
        for _ in 0..backslashes * 2 {
            out.push('\\');
        }
        out.push('"');
        out
    }

    type WinResult<T> = Result<T, String>;

    // SAFETY (whole module): each unsafe block is paired with the
    // handle/pointer lifetime noted inline; this crate exists to be
    // the one place Win32 FFI is allowed (ADR 0028).
    unsafe fn create_job(cfg: &Config) -> WinResult<HANDLE> {
        let job =
            CreateJobObjectW(None, PCWSTR::null()).map_err(|e| format!("CreateJobObjectW: {e}"))?;
        let mut flags = JOB_OBJECT_LIMIT(0);
        if cfg.kill_on_close {
            flags |= JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        }
        if let Some(max) = cfg.max_processes {
            flags |= JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
            let _ = max;
        }
        if cfg.job_memory_bytes.is_some() {
            flags |= JOB_OBJECT_LIMIT_JOB_MEMORY;
        }
        if cfg.breakaway_ok {
            flags |= JOB_OBJECT_LIMIT_BREAKAWAY_OK;
        }
        let info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION {
            BasicLimitInformation: JOBOBJECT_BASIC_LIMIT_INFORMATION {
                LimitFlags: flags,
                ActiveProcessLimit: cfg.max_processes.unwrap_or(0),
                ..Default::default()
            },
            JobMemoryLimit: cfg.job_memory_bytes.unwrap_or(0) as usize,
            ..Default::default()
        };
        let res = SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            &info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION as *const std::ffi::c_void,
            std::mem::size_of_val(&info) as u32,
        );
        if let Err(e) = res {
            let _ = CloseHandle(job);
            return Err(format!("SetInformationJobObject: {e}"));
        }
        Ok(job)
    }

    unsafe fn restricted_token(cfg: &Config) -> WinResult<HANDLE> {
        let mut current: HANDLE = HANDLE::default();
        OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_DUPLICATE | TOKEN_ASSIGN_PRIMARY | TOKEN_QUERY,
            &mut current,
        )
        .map_err(|e| format!("OpenProcessToken: {e}"))?;
        let mut privs: Vec<LUID_AND_ATTRIBUTES> = Vec::new();
        for name in &cfg.disabled_privileges {
            let wide_name = wide(std::ffi::OsStr::new(name));
            let mut luid = LUID::default();
            match LookupPrivilegeValueW(PCWSTR::null(), PCWSTR(wide_name.as_ptr()), &mut luid) {
                Ok(()) => privs.push(LUID_AND_ATTRIBUTES {
                    Luid: luid,
                    Attributes: TOKEN_PRIVILEGES_ATTRIBUTES(0x4), // SE_PRIVILEGE_REMOVED
                }),
                Err(e) => {
                    let _ = CloseHandle(current);
                    return Err(format!("LookupPrivilegeValueW({name}): {e}"));
                }
            }
        }
        let mut new_token: HANDLE = HANDLE::default();
        let res = CreateRestrictedToken(
            current,
            DISABLE_MAX_PRIVILEGE | LUA_TOKEN,
            None,
            if privs.is_empty() {
                None
            } else {
                Some(privs.as_slice())
            },
            None,
            &mut new_token,
        );
        let _ = CloseHandle(current);
        res.map_err(|e| format!("CreateRestrictedToken: {e}"))?;
        Ok(new_token)
    }

    fn local_free(ptr: *mut std::ffi::c_void) {
        if !ptr.is_null() {
            unsafe {
                let _ = windows::Win32::Foundation::LocalFree(Some(HLOCAL(ptr)));
            }
        }
    }

    /// Attempts and lock wait for one DACL read-modify-write
    /// (M3-48): the lock serialises cooperating helpers, the
    /// verify-and-retry loop catches a lost update from any
    /// writer that did not take the lock.
    const MAX_DACL_ATTEMPTS: u32 = 5;
    const DACL_LOCK_TIMEOUT_MS: u32 = 30_000;

    /// Machine-wide lock serialising DACL edits in this helper
    /// (M3-48, goal 3). Two helpers granting to the same object
    /// at once otherwise race: both read the DACL, each adds its
    /// own SID, and the second write silently drops the first
    /// helper's entry. The mutex lives in the Local namespace
    /// (helpers run in the browser's logon session, so they
    /// share it); a helper that cannot take it in time proceeds
    /// unlocked but verifies its write and retries, so holders
    /// in another session still cannot lose its entry.
    struct DaclLock {
        handle: HANDLE,
        acquired: bool,
    }

    impl DaclLock {
        unsafe fn acquire(timeout_ms: u32) -> Self {
            use windows::Win32::Foundation::{WAIT_ABANDONED, WAIT_OBJECT_0};
            let name_wide = wide(std::ffi::OsStr::new("Local\\SpiralWinlaunchDacl-v1"));
            let handle = match CreateMutexW(None, false, PCWSTR(name_wide.as_ptr())) {
                Ok(handle) => handle,
                Err(e) => {
                    trace(&format!("CreateMutexW for DACL lock skipped: {e}"));
                    return Self {
                        handle: HANDLE::default(),
                        acquired: false,
                    };
                }
            };
            let wait = windows::Win32::System::Threading::WaitForSingleObject(handle, timeout_ms);
            // WAIT_ABANDONED: the previous owner died holding the
            // lock; the mutex is ours and the DACL it guarded is
            // re-read by the caller before any write.
            let acquired = wait.0 == WAIT_OBJECT_0.0 || wait.0 == WAIT_ABANDONED.0;
            if !acquired {
                trace(&format!(
                    "DACL lock wait ended ({}) without ownership; proceeding with verify-retry",
                    wait.0
                ));
            }
            Self { handle, acquired }
        }
    }

    impl Drop for DaclLock {
        fn drop(&mut self) {
            if self.acquired {
                unsafe {
                    let _ = ReleaseMutex(self.handle);
                }
            }
            if !self.handle.is_invalid() {
                unsafe {
                    let _ = CloseHandle(self.handle);
                }
            }
        }
    }

    fn dacl_backoff(attempt: u32) {
        let base = 10u64 << attempt.min(4);
        let jitter = u64::from(std::process::id() % 13);
        std::thread::sleep(std::time::Duration::from_millis(base + jitter));
    }

    /// True when `acl` carries an ALLOW ACE for `sid` (any mask,
    /// any flags): the revocation presence check. The byte rules
    /// live in [`crate::grant_logic::ace_is_allow_for_sid`].
    unsafe fn acl_has_allow_for_sid(acl: *const ACL, sid: PSID) -> bool {
        use windows::Win32::Security::{GetAce, GetLengthSid};
        if acl.is_null() {
            return false;
        }
        let sid_len = GetLengthSid(sid) as usize;
        let sid_bytes = std::slice::from_raw_parts(sid.0 as *const u8, sid_len);
        let ace_count =
            *(acl as *const u8).add(4) as usize | ((*(acl as *const u8).add(5) as usize) << 8);
        for i in 0..ace_count {
            let mut ace_ptr: *mut std::ffi::c_void = std::ptr::null_mut();
            if GetAce(acl, i as u32, &mut ace_ptr).is_err() || ace_ptr.is_null() {
                continue;
            }
            let size = *(ace_ptr as *const u8).add(2) as usize
                | ((*(ace_ptr as *const u8).add(3) as usize) << 8);
            if size < 8 {
                continue;
            }
            let ace_bytes = std::slice::from_raw_parts(ace_ptr as *const u8, size);
            if ace_is_allow_for_sid(ace_bytes, sid_bytes) {
                return true;
            }
        }
        false
    }

    /// Rebuild `old` without this launch's ALLOW ACEs for `sid`,
    /// as owned ACL bytes the caller installs and then drops.
    /// Every other ACE is copied byte-for-byte, order included,
    /// so revocation changes nothing it does not remove (unlike
    /// a `REVOKE_ACCESS` entry, whose matching rules on generic
    /// masks are the reason this rebuild exists).
    unsafe fn dacl_without_sid(old: *const ACL, sid: PSID) -> WinResult<Vec<u32>> {
        use windows::Win32::Security::{AddAce, GetAce, GetLengthSid, ACE_REVISION};
        let sid_len = GetLengthSid(sid) as usize;
        let sid_bytes = std::slice::from_raw_parts(sid.0 as *const u8, sid_len);
        let ace_count =
            *(old as *const u8).add(4) as usize | ((*(old as *const u8).add(5) as usize) << 8);
        let mut kept: Vec<Vec<u8>> = Vec::new();
        let mut total = 8usize; // ACL header
        for i in 0..ace_count {
            let mut ace_ptr: *mut std::ffi::c_void = std::ptr::null_mut();
            if GetAce(old, i as u32, &mut ace_ptr).is_err() || ace_ptr.is_null() {
                continue;
            }
            let size = *(ace_ptr as *const u8).add(2) as usize
                | ((*(ace_ptr as *const u8).add(3) as usize) << 8);
            if size < 8 {
                continue;
            }
            let ace_bytes = std::slice::from_raw_parts(ace_ptr as *const u8, size);
            if !ace_is_allow_for_sid(ace_bytes, sid_bytes) {
                kept.push(ace_bytes.to_vec());
                total += size;
            }
        }
        // Preserve the source revision (2, or 4 when it carries
        // object-specific ACEs): forcing ACL_REVISION would make
        // `AddAce` refuse a revision-4 source.
        let revision = *(old as *const u8);
        // `words` keeps the buffer aligned for `ACL` (4 bytes);
        // a `Vec<u8>` allocation carries no such guarantee.
        let mut words = vec![0u32; total.div_ceil(4)];
        let acl_ptr = words.as_mut_ptr() as *mut ACL;
        // `CreateAcl` is not bound in windows 0.62, so initialise
        // the header the same way it does (revision, total size,
        // zero ACEs); `AddAce` then appends and keeps the counts.
        {
            let header = &mut *acl_ptr;
            header.AclRevision = revision;
            header.AclSize = total as u16;
            header.AceCount = 0;
        }
        for ace in &kept {
            // u32::MAX starting index appends.
            AddAce(
                acl_ptr,
                ACE_REVISION(u32::from(revision)),
                u32::MAX,
                ace.as_ptr() as *const std::ffi::c_void,
                ace.len() as u32,
            )
            .map_err(|e| format!("AddAce: {e}"))?;
        }
        Ok(words)
    }

    /// True when `acl` already carries an ALLOW ACE for `sid`
    /// whose mask covers `rights` and whose inherit flags cover
    /// `inheritance` — the grant is then already in effect and the
    /// (on this machine, sometimes very slow) DACL rewrite can be
    /// skipped. Reads are cheap; writes on huge directories like
    /// %TEMP% took 67s in the probe log.
    unsafe fn acl_already_grants(
        acl: *const ACL,
        sid: PSID,
        rights: u32,
        inheritance: u32,
    ) -> bool {
        use windows::Win32::Security::{GetAce, GetLengthSid, ACCESS_ALLOWED_ACE};
        if acl.is_null() {
            return false;
        }
        let sid_len = GetLengthSid(sid) as usize;
        // ACL header: AclRevision(1) Sbz1(1) AclSize(2) AceCount(2) Sbz2(2) = 8 bytes.
        let ace_count =
            *(acl as *const u8).add(4) as usize | ((*(acl as *const u8).add(5) as usize) << 8);
        for i in 0..ace_count {
            let mut ace_ptr: *mut std::ffi::c_void = std::ptr::null_mut();
            if GetAce(acl, i as u32, &mut ace_ptr).is_err() || ace_ptr.is_null() {
                continue;
            }
            let ace = &*(ace_ptr as *const ACCESS_ALLOWED_ACE);
            // ACE type 0 = ACCESS_ALLOWED_ACE.
            if ace.Header.AceType != 0 {
                continue;
            }
            // INHERIT_ONLY_ACE (0x8) applies to children, not to this
            // object: it must never satisfy a direct grant check.
            if ace.Header.AceFlags & 0x8 != 0 {
                continue;
            }
            if (ace.Mask & rights) != rights {
                continue;
            }
            if inheritance != 0 && (ace.Header.AceFlags as u32 & inheritance) != inheritance {
                continue;
            }
            let ace_sid =
                (ace_ptr as *const u8).add(std::mem::offset_of!(ACCESS_ALLOWED_ACE, SidStart));
            if GetLengthSid(PSID(ace_sid as *mut std::ffi::c_void)) as usize != sid_len {
                continue;
            }
            if std::slice::from_raw_parts(ace_sid, sid_len)
                == std::slice::from_raw_parts(sid.0 as *const u8, sid_len)
            {
                return true;
            }
        }
        false
    }

    /// [`grant_acl_once`] under the DACL lock, verified by
    /// re-reading the DACL after the write (M3-48): a concurrent
    /// writer that overwrote our entry between our read and
    /// write is caught here and the grant is re-applied, so two
    /// helpers editing one DACL cannot lose each other's entry.
    unsafe fn grant_acl(dir: &Path, sid: PSID, rights: u32, inheritance: u32) -> WinResult<()> {
        use windows::Win32::Foundation::ERROR_SUCCESS;
        let mut last_err = String::new();
        for attempt in 0..MAX_DACL_ATTEMPTS {
            let once = {
                let _lock = DaclLock::acquire(DACL_LOCK_TIMEOUT_MS);
                grant_acl_once(dir, sid, rights, inheritance)
            };
            match once {
                Ok(()) => {
                    // Verify outside the lock: the kernel DACL is
                    // the state that matters, whoever wrote last.
                    let wide_name = wide(dir.as_os_str());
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
                    if err != ERROR_SUCCESS {
                        last_err = format!(
                            "verifying grant on {}: WIN32_ERROR({})",
                            dir.display(),
                            err.0
                        );
                    } else {
                        // A null DACL allows everyone, so it
                        // already satisfies the grant (as the
                        // handle form's check above does).
                        let present =
                            dacl.is_null() || acl_already_grants(dacl, sid, rights, inheritance);
                        local_free(sd.0);
                        if present {
                            return Ok(());
                        }
                        last_err = format!(
                            "grant on {} was overwritten by a concurrent writer",
                            dir.display()
                        );
                    }
                }
                Err(e) => last_err = e,
            }
            if attempt + 1 < MAX_DACL_ATTEMPTS {
                dacl_backoff(attempt);
            }
        }
        Err(last_err)
    }

    /// Add one inheriting ALLOW ACE for `sid` to `dir` and to
    /// everything already below it.
    ///
    /// `SetNamedSecurityInfoW` walks the whole subtree to refresh
    /// inherited entries, so its cost grows with the contents (even
    /// for an ACE that does not inherit). Use it only on the scratch
    /// and profile roots; ancestors and the program go through
    /// [`grant_object_only`]. Callers hold the DACL lock (see
    /// [`grant_acl`]).
    unsafe fn grant_acl_once(
        dir: &Path,
        sid: PSID,
        rights: u32,
        inheritance: u32,
    ) -> WinResult<()> {
        trace(&format!("grant_acl start {}", dir.display()));
        use windows::Win32::Foundation::ERROR_SUCCESS;
        let wide_name = wide(dir.as_os_str());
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
        if err != ERROR_SUCCESS {
            return Err(format!(
                "GetNamedSecurityInfoW({}): WIN32_ERROR({})",
                dir.display(),
                err.0
            ));
        }
        if dacl.is_null() {
            // A null DACL already allows everyone (the handle
            // form treats it the same way); adding an entry
            // would replace it with one allowing only `sid`.
            local_free(sd.0);
            return Ok(());
        }
        if acl_already_grants(dacl, sid, rights, inheritance) {
            trace(&format!("grant_acl already present {}", dir.display()));
            local_free(sd.0);
            return Ok(());
        }
        let trustee = TRUSTEE_W {
            pMultipleTrustee: std::ptr::null_mut(),
            MultipleTrusteeOperation: NO_MULTIPLE_TRUSTEE,
            TrusteeForm: TRUSTEE_IS_SID,
            TrusteeType: TRUSTEE_IS_USER,
            ptstrName: PWSTR(sid.0 as *mut u16),
        };
        let ea = EXPLICIT_ACCESS_W {
            grfAccessPermissions: rights,
            grfAccessMode: SET_ACCESS,
            grfInheritance: ACE_FLAGS(inheritance),
            Trustee: trustee,
        };
        let mut new_dacl: *mut ACL = std::ptr::null_mut();
        let err = SetEntriesInAclW(Some(&[ea]), Some(dacl), &mut new_dacl);
        let result = if err != ERROR_SUCCESS {
            Err(format!(
                "SetEntriesInAclW({}): WIN32_ERROR({})",
                dir.display(),
                err.0
            ))
        } else {
            let err2 = SetNamedSecurityInfoW(
                PCWSTR(wide_name.as_ptr()),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                None,
                None,
                Some(new_dacl),
                None,
            );
            if err2 == ERROR_SUCCESS {
                Ok(())
            } else {
                Err(format!(
                    "SetNamedSecurityInfoW({}): WIN32_ERROR({})",
                    dir.display(),
                    err2.0
                ))
            }
        };
        local_free(new_dacl as *mut std::ffi::c_void);
        local_free(sd.0);
        result
    }

    /// Remove this launch's ALLOW ACEs for `sid` from `dir` (and,
    /// via the by-name refresh, from everything below it) under
    /// the DACL lock with verify-and-retry, mirroring
    /// [`grant_acl`] (M3-48). An absent entry is already the goal
    /// state, so objects whose best-effort grant was refused are
    /// quietly left alone.
    unsafe fn revoke_acl(dir: &Path, sid: PSID) -> WinResult<()> {
        use windows::Win32::Foundation::{
            ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS,
        };
        // Absent entry: already revoked, and no lock is taken
        // (M3-48 fix round 3, mirroring `revoke_object_only`):
        // a sweep re-checking many dead launches against the
        // shared objects must not queue on the DACL mutex for
        // objects that carry nothing of the dead SID. The locked
        // pass below re-reads under the lock, so a writer racing
        // this check is still caught by the verify step.
        match named_dacl_carries_sid(dir, sid) {
            Ok(false) => return Ok(()),
            Err(e) => return Err(e),
            Ok(true) => {}
        }
        let mut last_err = String::new();
        for attempt in 0..MAX_DACL_ATTEMPTS {
            let once = {
                let _lock = DaclLock::acquire(DACL_LOCK_TIMEOUT_MS);
                revoke_acl_once(dir, sid)
            };
            match once {
                Ok(()) => {
                    let wide_name = wide(dir.as_os_str());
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
                    if err == ERROR_FILE_NOT_FOUND || err == ERROR_PATH_NOT_FOUND {
                        // The object (or a parent directory) is
                        // gone, so its entries are gone with it:
                        // already revoked.
                        return Ok(());
                    }
                    if err != ERROR_SUCCESS {
                        last_err = format!(
                            "verifying revocation on {}: WIN32_ERROR({})",
                            dir.display(),
                            err.0
                        );
                    } else {
                        let present = acl_has_allow_for_sid(dacl, sid);
                        local_free(sd.0);
                        if !present {
                            return Ok(());
                        }
                        last_err = format!(
                            "revocation on {} was overwritten by a concurrent writer",
                            dir.display()
                        );
                    }
                }
                Err(e) => last_err = e,
            }
            if attempt + 1 < MAX_DACL_ATTEMPTS {
                dacl_backoff(attempt);
            }
        }
        Err(last_err)
    }

    /// Whether `dir`'s DACL carries an ALLOW entry for `sid`,
    /// read by name without the DACL lock (M3-48 fix round 3):
    /// the pre-check that lets [`revoke_acl`] skip the lock when
    /// the revocation goal is already reached. A missing path
    /// reads as `Ok(false)`: its entries died with it. Other read
    /// failures are errors — only a proven absence (or a proven
    /// nothing-to-remove) is success.
    unsafe fn named_dacl_carries_sid(path: &Path, sid: PSID) -> WinResult<bool> {
        use windows::Win32::Foundation::{
            ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS,
        };
        let wide_name = wide(path.as_os_str());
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
        if err == ERROR_FILE_NOT_FOUND || err == ERROR_PATH_NOT_FOUND {
            return Ok(false);
        }
        if err != ERROR_SUCCESS {
            return Err(format!(
                "GetNamedSecurityInfoW({}): WIN32_ERROR({})",
                path.display(),
                err.0
            ));
        }
        // A null DACL allows everyone: nothing of ours to
        // remove, matching `revoke_acl_once`.
        let present = !dacl.is_null() && acl_has_allow_for_sid(dacl, sid);
        local_free(sd.0);
        Ok(present)
    }

    /// One by-name revocation attempt; the caller holds the lock.
    unsafe fn revoke_acl_once(dir: &Path, sid: PSID) -> WinResult<()> {
        use windows::Win32::Foundation::{
            ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS,
        };
        trace(&format!("revoke_acl {}", dir.display()));
        let wide_name = wide(dir.as_os_str());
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
        if err == ERROR_FILE_NOT_FOUND || err == ERROR_PATH_NOT_FOUND {
            // Deleted before we could revoke (a scratch root the
            // child removed): its entries died with it.
            return Ok(());
        }
        if err != ERROR_SUCCESS {
            return Err(format!(
                "GetNamedSecurityInfoW({}): WIN32_ERROR({})",
                dir.display(),
                err.0
            ));
        }
        // Null DACL (everyone allowed) or no entry of ours: the
        // revocation goal state is already reached.
        if dacl.is_null() || !acl_has_allow_for_sid(dacl, sid) {
            local_free(sd.0);
            return Ok(());
        }
        let result = match dacl_without_sid(dacl, sid) {
            Ok(filtered) => {
                let err2 = SetNamedSecurityInfoW(
                    PCWSTR(wide_name.as_ptr()),
                    SE_FILE_OBJECT,
                    DACL_SECURITY_INFORMATION,
                    None,
                    None,
                    Some(filtered.as_ptr() as *mut ACL),
                    None,
                );
                if err2 == ERROR_SUCCESS {
                    Ok(())
                } else {
                    Err(format!(
                        "SetNamedSecurityInfoW({}): WIN32_ERROR({})",
                        dir.display(),
                        err2.0
                    ))
                }
            }
            Err(e) => Err(e),
        };
        local_free(sd.0);
        result
    }

    /// Grant `rights` to `sid` on an already-open handle's DACL
    /// (the handle-based form of [`grant_acl`], for objects the
    /// by-name APIs reject — named pipes: `SE_FILE_OBJECT` by
    /// name fails `ERROR_INVALID_PARAMETER`, `SE_KERNEL_OBJECT`
    /// by name fails `ERROR_BAD_PATHNAME`; measured on
    /// `test-windows`, M3-08).
    unsafe fn grant_dacl_on_handle_once(handle: HANDLE, sid: PSID, rights: u32) -> WinResult<()> {
        use windows::Win32::Foundation::ERROR_SUCCESS;
        let mut sd = PSECURITY_DESCRIPTOR::default();
        let mut dacl: *mut ACL = std::ptr::null_mut();
        let err = GetSecurityInfo(
            handle,
            SE_KERNEL_OBJECT,
            DACL_SECURITY_INFORMATION,
            None,
            None,
            Some(&mut dacl),
            None,
            Some(&mut sd as *mut _),
        );
        if err != ERROR_SUCCESS {
            return Err(format!("GetSecurityInfo(handle): WIN32_ERROR({})", err.0));
        }
        // A null DACL already allows everyone; adding an entry would
        // replace it with one that allows only `sid`.
        if dacl.is_null() || acl_already_grants(dacl, sid, rights, 0) {
            local_free(sd.0);
            return Ok(());
        }
        let trustee = TRUSTEE_W {
            pMultipleTrustee: std::ptr::null_mut(),
            MultipleTrusteeOperation: NO_MULTIPLE_TRUSTEE,
            TrusteeForm: TRUSTEE_IS_SID,
            TrusteeType: TRUSTEE_IS_USER,
            ptstrName: PWSTR(sid.0 as *mut u16),
        };
        let ea = EXPLICIT_ACCESS_W {
            grfAccessPermissions: rights,
            grfAccessMode: SET_ACCESS,
            grfInheritance: ACE_FLAGS(0),
            Trustee: trustee,
        };
        let mut new_dacl: *mut ACL = std::ptr::null_mut();
        let err = SetEntriesInAclW(Some(&[ea]), Some(dacl), &mut new_dacl);
        let result = if err != ERROR_SUCCESS {
            Err(format!("SetEntriesInAclW(handle): WIN32_ERROR({})", err.0))
        } else {
            set_dacl_keeping_control(handle, sd, new_dacl)
        };
        local_free(new_dacl as *mut std::ffi::c_void);
        local_free(sd.0);
        result
    }

    /// Install `dacl` on the object behind `handle` alone, keeping
    /// the inheritance flags of `old` (the descriptor it came from).
    ///
    /// `SetKernelObjectSecurity` never visits children. It also
    /// takes the flags from the new descriptor, so without the copy
    /// a folder that blocks inheritance (a user's home) would start
    /// inheriting from its parent again.
    unsafe fn set_dacl_keeping_control(
        handle: HANDLE,
        old: PSECURITY_DESCRIPTOR,
        dacl: *const ACL,
    ) -> WinResult<()> {
        let mut control = 0u16;
        let mut revision = 0u32;
        GetSecurityDescriptorControl(old, &mut control, &mut revision)
            .map_err(|e| format!("GetSecurityDescriptorControl: {e}"))?;
        let mut keep = SECURITY_DESCRIPTOR_CONTROL(control & SE_DACL_PROTECTED.0);
        if control & SE_DACL_AUTO_INHERITED.0 != 0 {
            // The kernel keeps AUTO_INHERITED only when asked to.
            keep |= SE_DACL_AUTO_INHERITED | SE_DACL_AUTO_INHERIT_REQ;
        }
        let mut descriptor = SECURITY_DESCRIPTOR::default();
        let new = PSECURITY_DESCRIPTOR(std::ptr::from_mut(&mut descriptor).cast());
        InitializeSecurityDescriptor(new, 1)
            .map_err(|e| format!("InitializeSecurityDescriptor: {e}"))?;
        SetSecurityDescriptorDacl(new, true, Some(dacl), false)
            .map_err(|e| format!("SetSecurityDescriptorDacl: {e}"))?;
        SetSecurityDescriptorControl(
            new,
            SE_DACL_PROTECTED | SE_DACL_AUTO_INHERITED | SE_DACL_AUTO_INHERIT_REQ,
            keep,
        )
        .map_err(|e| format!("SetSecurityDescriptorControl: {e}"))?;
        SetKernelObjectSecurity(handle, DACL_SECURITY_INFORMATION, new)
            .map_err(|e| format!("SetKernelObjectSecurity: {e}"))
    }

    /// Grant one planned target (see
    /// [`crate::grant_logic::grant_targets`]).
    unsafe fn grant_one(target: &GrantTarget, sid: PSID) -> WinResult<()> {
        match target.kind {
            GrantKind::ByName => grant_acl(&target.path, sid, target.rights, target.inheritance),
            GrantKind::ObjectOnly => grant_object_only(&target.path, sid, target.rights),
        }
    }

    /// Revoke one planned target's grants for `sid`.
    unsafe fn revoke_one(target: &GrantTarget, sid: PSID) -> WinResult<()> {
        match target.kind {
            GrantKind::ByName => revoke_acl(&target.path, sid),
            GrantKind::ObjectOnly => revoke_object_only(&target.path, sid),
        }
    }

    /// Revoke every recorded grant; true when all are removed.
    /// Failures are reported here (never swallowed): before
    /// readiness the report is held in the diagnostic buffer
    /// and emitted after the ready file, afterwards it is
    /// emitted at once. The entry is left for the next launch's
    /// sweep, and the caller keeps the profile and its registry
    /// entry so that sweep can find the SID again (M3-48).
    unsafe fn revoke_grants(grants: &[GrantTarget], sid: PSID) -> bool {
        let mut all = true;
        for target in grants {
            if let Err(e) = revoke_one(target, sid) {
                report_line(format!(
                    "spiral-sandbox-winlaunch: revoking grant on {} failed: {e}",
                    target.path.display()
                ));
                all = false;
            }
        }
        all
    }

    /// Add one non-inheriting ALLOW ACE for `sid` to `path` itself
    /// under the DACL lock with verify-and-retry (M3-48), as
    /// [`grant_acl`] does for the by-name form. Constant cost:
    /// nothing below `path` is visited (M3-35).
    unsafe fn grant_object_only(path: &Path, sid: PSID, rights: u32) -> WinResult<()> {
        use windows::Win32::Foundation::ERROR_SUCCESS;
        trace(&format!("grant_object_only {}", path.display()));
        let mut last_err = String::new();
        for attempt in 0..MAX_DACL_ATTEMPTS {
            let wide_name = wide(path.as_os_str());
            let handle = CreateFileW(
                PCWSTR(wide_name.as_ptr()),
                READ_CONTROL.0 | WRITE_DAC.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                None,
                OPEN_EXISTING,
                // Required to open a directory.
                FILE_FLAG_BACKUP_SEMANTICS,
                None,
            )
            .map_err(|e| format!("CreateFileW({}): {e}", path.display()))?;
            let once = {
                let _lock = DaclLock::acquire(DACL_LOCK_TIMEOUT_MS);
                grant_dacl_on_handle_once(handle, sid, rights)
            };
            let outcome = match once {
                Ok(()) => {
                    let mut sd = PSECURITY_DESCRIPTOR::default();
                    let mut dacl: *mut ACL = std::ptr::null_mut();
                    let err = GetSecurityInfo(
                        handle,
                        SE_KERNEL_OBJECT,
                        DACL_SECURITY_INFORMATION,
                        None,
                        None,
                        Some(&mut dacl),
                        None,
                        Some(&mut sd as *mut _),
                    );
                    if err != ERROR_SUCCESS {
                        Err(format!(
                            "verifying grant on {}: WIN32_ERROR({})",
                            path.display(),
                            err.0
                        ))
                    } else {
                        // Null DACL means everyone is allowed
                        // already, matching the check in
                        // `grant_dacl_on_handle_once`.
                        let present = dacl.is_null() || acl_already_grants(dacl, sid, rights, 0);
                        local_free(sd.0);
                        if present {
                            Ok(())
                        } else {
                            Err(format!(
                                "grant on {} was overwritten by a concurrent writer",
                                path.display()
                            ))
                        }
                    }
                }
                Err(e) => Err(e),
            };
            let _ = CloseHandle(handle);
            match outcome {
                Ok(()) => return Ok(()),
                Err(e) => last_err = format!("{}: {e}", path.display()),
            }
            if attempt + 1 < MAX_DACL_ATTEMPTS {
                dacl_backoff(attempt);
            }
        }
        Err(last_err)
    }

    /// Remove this launch's ALLOW ACEs for `sid` from `path`
    /// itself (M3-48), the mirror of [`grant_object_only`]:
    /// locked, verified, and tolerant of an absent entry.
    ///
    /// The DACL is read before any write is requested
    /// (M3-48 fix round 2): a best-effort grant this
    /// launch never actually made — on an unwritable system
    /// ancestor such as `C:\Users`, which refuses `WRITE_DAC`
    /// but reads fine — must count as already revoked, not as a
    /// failure. Only a DACL that actually carries this SID
    /// needs the `WRITE_DAC` reopen, which then fails as before
    /// when the write truly cannot be made.
    unsafe fn revoke_object_only(path: &Path, sid: PSID) -> WinResult<()> {
        use windows::Win32::Foundation::ERROR_SUCCESS;
        // Absent entry: already revoked (mirrors `revoke_acl_once`,
        // which reads first and only writes when the SID is
        // present). The read needs only `READ_CONTROL`, so an
        // object that refuses `WRITE_DAC` still revokes cleanly
        // here when it carries nothing of ours.
        match object_dacl_carries_sid(path, sid) {
            Ok(false) => return Ok(()),
            Err(e) => return Err(e),
            Ok(true) => {}
        }
        // Traced only once write work is actually needed
        // (M3-48 fix round 3): the sweep re-checks every dead
        // launch against the shared objects before readiness.
        // Before readiness the line is held in the diagnostic
        // buffer and emitted after the ready file (fix round
        // 4), so it cannot fill the unread pipe.
        trace(&format!("revoke_object_only {}", path.display()));
        let mut last_err = String::new();
        for attempt in 0..MAX_DACL_ATTEMPTS {
            let wide_name = wide(path.as_os_str());
            let handle = match CreateFileW(
                PCWSTR(wide_name.as_ptr()),
                READ_CONTROL.0 | WRITE_DAC.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                None,
                OPEN_EXISTING,
                // Required to open a directory.
                FILE_FLAG_BACKUP_SEMANTICS,
                None,
            ) {
                Ok(handle) => handle,
                // Deleted before we could revoke: its entries
                // died with it, so this is already revoked.
                Err(e) if matches!(e.code().0 as u32, 0x8007_0002 | 0x8007_0003) => {
                    return Ok(());
                }
                Err(e) => {
                    return Err(format!("CreateFileW({}): {e}", path.display()));
                }
            };
            let once = {
                let _lock = DaclLock::acquire(DACL_LOCK_TIMEOUT_MS);
                revoke_dacl_on_handle_once(handle, sid)
            };
            let outcome = match once {
                Ok(()) => {
                    let mut sd = PSECURITY_DESCRIPTOR::default();
                    let mut dacl: *mut ACL = std::ptr::null_mut();
                    let err = GetSecurityInfo(
                        handle,
                        SE_KERNEL_OBJECT,
                        DACL_SECURITY_INFORMATION,
                        None,
                        None,
                        Some(&mut dacl),
                        None,
                        Some(&mut sd as *mut _),
                    );
                    if err != ERROR_SUCCESS {
                        Err(format!(
                            "verifying revocation on {}: WIN32_ERROR({})",
                            path.display(),
                            err.0
                        ))
                    } else {
                        let present = acl_has_allow_for_sid(dacl, sid);
                        local_free(sd.0);
                        if !present {
                            Ok(())
                        } else {
                            Err(format!(
                                "revocation on {} was overwritten by a concurrent writer",
                                path.display()
                            ))
                        }
                    }
                }
                Err(e) => Err(e),
            };
            let _ = CloseHandle(handle);
            match outcome {
                Ok(()) => return Ok(()),
                Err(e) => last_err = format!("{}: {e}", path.display()),
            }
            if attempt + 1 < MAX_DACL_ATTEMPTS {
                dacl_backoff(attempt);
            }
        }
        Err(last_err)
    }

    /// Whether `path`'s DACL carries an ALLOW entry for `sid`,
    /// read with `READ_CONTROL` alone (M3-48 fix round 2).
    /// A missing path reads as `Ok(false)`: its entries died
    /// with it. Other read failures are errors — only a proven
    /// absence (or a proven nothing-to-remove) is success.
    unsafe fn object_dacl_carries_sid(path: &Path, sid: PSID) -> WinResult<bool> {
        use windows::Win32::Foundation::ERROR_SUCCESS;
        let wide_name = wide(path.as_os_str());
        let handle = match CreateFileW(
            PCWSTR(wide_name.as_ptr()),
            READ_CONTROL.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            // Required to open a directory.
            FILE_FLAG_BACKUP_SEMANTICS,
            None,
        ) {
            Ok(handle) => handle,
            // Deleted before we could look: its entries died
            // with it, so this is already revoked.
            Err(e) if matches!(e.code().0 as u32, 0x8007_0002 | 0x8007_0003) => {
                return Ok(false);
            }
            Err(e) => {
                return Err(format!(
                    "CreateFileW({}) for revocation read: {e}",
                    path.display()
                ));
            }
        };
        let mut sd = PSECURITY_DESCRIPTOR::default();
        let mut dacl: *mut ACL = std::ptr::null_mut();
        let err = GetSecurityInfo(
            handle,
            SE_KERNEL_OBJECT,
            DACL_SECURITY_INFORMATION,
            None,
            None,
            Some(&mut dacl),
            None,
            Some(&mut sd as *mut _),
        );
        let result = if err != ERROR_SUCCESS {
            Err(format!(
                "GetSecurityInfo(handle) on {}: WIN32_ERROR({})",
                path.display(),
                err.0
            ))
        } else {
            // A null DACL allows everyone: nothing of ours to
            // remove, matching `revoke_dacl_on_handle_once`.
            Ok(!dacl.is_null() && acl_has_allow_for_sid(dacl, sid))
        };
        local_free(sd.0);
        let _ = CloseHandle(handle);
        result
    }

    /// One handle-based revocation attempt; the caller holds the
    /// lock. A null DACL or an absent entry is already revoked.
    unsafe fn revoke_dacl_on_handle_once(handle: HANDLE, sid: PSID) -> WinResult<()> {
        use windows::Win32::Foundation::ERROR_SUCCESS;
        let mut sd = PSECURITY_DESCRIPTOR::default();
        let mut dacl: *mut ACL = std::ptr::null_mut();
        let err = GetSecurityInfo(
            handle,
            SE_KERNEL_OBJECT,
            DACL_SECURITY_INFORMATION,
            None,
            None,
            Some(&mut dacl),
            None,
            Some(&mut sd as *mut _),
        );
        if err != ERROR_SUCCESS {
            return Err(format!("GetSecurityInfo(handle): WIN32_ERROR({})", err.0));
        }
        if dacl.is_null() || !acl_has_allow_for_sid(dacl, sid) {
            local_free(sd.0);
            return Ok(());
        }
        let result = match dacl_without_sid(dacl, sid) {
            Ok(filtered) => set_dacl_keeping_control(handle, sd, filtered.as_ptr() as *const ACL),
            Err(e) => Err(e),
        };
        local_free(sd.0);
        result
    }

    /// Duplicate the browser's pipe-server handle (named by raw
    /// value + owner pid) into this process and grant `rights`
    /// to `sid` on it. The browser passes the handle value as a
    /// plain integer so no `unsafe` is needed outside this
    /// crate; all handle manipulation stays here.
    unsafe fn grant_pipe_handle_acl(
        handle_value: u64,
        owner_pid: u32,
        sid: PSID,
        rights: u32,
    ) -> WinResult<()> {
        let source_process = OpenProcess(PROCESS_DUP_HANDLE, false, owner_pid)
            .map_err(|e| format!("OpenProcess({owner_pid}) for pipe grant: {e}"))?;
        let mut dup = HANDLE::default();
        // DUPLICATE_SAME_ACCESS: requesting GENERIC_ALL here
        // fails ACCESS_DENIED (measured on `test-windows`) —
        // the pipe handle's granted rights lack bits
        // GENERIC_ALL maps to (EA rights). Same-access gives
        // the duplicate exactly the source handle's rights,
        // which include READ_CONTROL + WRITE_DAC for the
        // security-info calls below.
        let dup_result = DuplicateHandle(
            source_process,
            HANDLE(handle_value as *mut std::ffi::c_void),
            GetCurrentProcess(),
            &mut dup,
            0,
            false,
            windows::Win32::Foundation::DUPLICATE_HANDLE_OPTIONS(0x0000_0002),
        );
        let _ = CloseHandle(source_process);
        dup_result.map_err(|e| format!("DuplicateHandle(pipe): {e}"))?;
        let result = grant_dacl_on_handle_once(dup, sid, rights);
        let _ = CloseHandle(dup);
        result
    }

    /// Directory holding one `<helper-pid>-<profile>.txt` entry
    /// per live launch (M3-48). It bounds what a killed helper
    /// leaves behind: the entry survives the helper, names its
    /// profile (from which the SID is derived) and the objects
    /// the launch granted, and, through the pid, proves the
    /// helper is gone — so a later launch that touches the same
    /// objects sweeps the residue before adding its own grants.
    /// Entries for helpers still running name a live pid and are
    /// never swept. Per-object residue is thus bounded by the
    /// launches running at once plus the dead launches no later
    /// launch has touched yet; a launch against an object always
    /// leaves that object with no dead entries the sweep could
    /// reach (see [`sweep_plan`]).
    fn live_registry_dir() -> PathBuf {
        std::env::temp_dir().join("spiral-winlaunch-live")
    }

    /// Records the planned full grant set before granting, so a
    /// killed helper is sweepable from the first grant; after
    /// granting, [`rewrite_live_entry`] narrows it to the grants
    /// actually made (M3-48 fix round 2). Best-effort: without the
    /// entry a killed helper's residue is simply never swept on
    /// this machine (traced, never fatal to the launch).
    fn write_live_entry(profile_name: &str, targets: &[LiveEntryTarget]) {
        let path = live_registry_dir().join(live_entry_file_name(std::process::id(), profile_name));
        if let Err(e) = write_live_entry_at(&path, profile_name, targets) {
            trace(&format!("live registry write skipped: {e}"));
        }
    }

    /// Record this launch as live, with the objects it is about
    /// to grant (the full plan, so a helper killed mid-grant is
    /// still sweepable).
    fn register_live_entry(profile_name: &str, targets: &[GrantTarget]) {
        let dir = live_registry_dir();
        if let Err(e) = std::fs::create_dir_all(&dir) {
            trace(&format!("live registry mkdir skipped: {e}"));
            return;
        }
        let recorded: Vec<LiveEntryTarget> = targets
            .iter()
            .map(|t| LiveEntryTarget {
                path: t.path.clone(),
                kind: t.kind,
            })
            .collect();
        write_live_entry(profile_name, &recorded);
    }

    /// Narrow this launch's registry entry to the grants it
    /// actually made (M3-48 fix round 2): a best-effort grant the
    /// machine refused (an unwritable system ancestor) left no
    /// entry, so the record must not carry it — a later sweep of
    /// this launch would otherwise chase an object that never
    /// received this SID (and, on an unwritable ancestor, could
    /// not be revoked even if it had). The plan write precedes
    /// granting so a mid-grant kill stays sweepable; this rewrite
    /// runs before the child is resumed, once every grant's
    /// outcome is known. Best-effort, like registration.
    fn rewrite_live_entry(profile_name: &str, grants: &[GrantTarget]) {
        let recorded: Vec<LiveEntryTarget> = grants
            .iter()
            .map(|t| LiveEntryTarget {
                path: t.path.clone(),
                kind: t.kind,
            })
            .collect();
        write_live_entry(profile_name, &recorded);
    }

    /// Drop this launch's registry entry after its grants were
    /// revoked and its profile deleted. Transient sharing failures
    /// (another process briefly holding the file) are retried
    /// before giving up (M3-106).
    fn remove_live_entry(profile_name: &str) {
        let path = live_registry_dir().join(live_entry_file_name(std::process::id(), profile_name));
        match registry_retry(|| std::fs::remove_file(&path), registry_backoff) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => trace(&format!("live registry remove skipped: {e}")),
        }
    }

    /// Whether `pid` names a running process. Only a proven
    /// absence counts as death: `OpenProcess` failing with
    /// `HRESULT_FROM_WIN32(ERROR_INVALID_PARAMETER)`
    /// (0x8007_0057 — `Error::code()` is an `HRESULT` in the
    /// `windows` crate, never the raw Win32 code 87), or a
    /// successful open whose process has already signalled exit
    /// (`WaitForSingleObject(handle, 0)` is not `WAIT_TIMEOUT`;
    /// a terminated process still opens while some other process
    /// holds a handle to it, as a test parent does). Any other
    /// failure (access denied on a protected process) is treated
    /// as alive, so a live helper is never swept on a guess.
    fn pid_alive(pid: u32) -> bool {
        if pid == 0 {
            return false;
        }
        use windows::Win32::Foundation::WAIT_OBJECT_0;
        use windows::Win32::System::Threading::{WaitForSingleObject, PROCESS_SYNCHRONIZE};
        unsafe {
            match OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
                false,
                pid,
            ) {
                Ok(handle) => {
                    let wait = WaitForSingleObject(handle, 0);
                    let _ = CloseHandle(handle);
                    // `WAIT_TIMEOUT` (not signalled) means still
                    // running; `WAIT_OBJECT_0` means exited. Any
                    // other outcome is inconclusive and stays
                    // conservative: alive.
                    wait.0 != WAIT_OBJECT_0.0
                }
                Err(e) => e.code().0 as u32 != 0x8007_0057,
            }
        }
    }

    /// Remove the grants of dead launches from the objects this
    /// launch touches (M3-48, goal 2). Runs before this launch
    /// registers itself, so every entry found is another
    /// launch's. Each entry records the objects its launch
    /// granted; this launch revokes the dead SID only from the
    /// recorded objects it also touches (see [`sweep_plan`]) and
    /// retires the profile and entry only once every recorded
    /// object has been covered — a launch touching disjoint
    /// objects leaves the entry for a launch that does, instead
    /// of stranding grants nobody can find again. A recorded
    /// object that no longer exists on disk counts as covered:
    /// its entries died with it (`RendererHost` deletes each
    /// renderer's scratch root at teardown), so retaining the
    /// dead launch forever would leak its profile and re-scan
    /// it on every launch (M3-48 fix round 2). Entries with no
    /// recorded targets (written by a helper predating
    /// recording) are swept from this launch's targets and then
    /// retained, since their remaining objects are unknowable.
    /// Best-effort per target and per entry: a failure is
    /// reported and the entry kept for the next sweep, never
    /// fatal to this launch — the grants this launch needs are
    /// still attempted afterwards, under the lock, one object at
    /// a time.
    ///
    /// Bounded work (M3-48 fix rounds 2–4): the sweep runs before
    /// the ready file, while the parent is not yet draining
    /// this helper's stderr, so an unbounded scan over every
    /// stale entry ever left behind can push readiness past the
    /// parent's 120-second deadline and fail closed (measured
    /// on `test-windows`, where each of dozens of helper
    /// invocations re-swept the whole retained backlog). The
    /// design keeps it bounded: an entry sharing no object
    /// with this launch costs one file read and no DACL work,
    /// a revocation whose SID is already absent costs one read
    /// and takes no lock, and the retained record is rewritten
    /// in place at the dead helper's own entry file — never
    /// under the sweeping helper's pid — to only the uncovered
    /// objects plus any target whose revocation failed (see
    /// [`sweep_retained_after`]), so covered objects stop
    /// costing work on later launches and the backlog drains
    /// monotonically instead of being re-fought in full by
    /// every launch. No diagnostic is written to stderr before
    /// readiness (fix round 4): the sweep keeps its one summary
    /// trace after the scan rather than one per entry, and
    /// every trace and per-target failure report — the sweep's
    /// included — is held in the diagnostic buffer and emitted
    /// only after the ready file is published, so a large
    /// retained backlog cannot fill the unread pipe and stall
    /// the helper inside a stderr write (measured on
    /// `test-windows`: every helper's last trace was mid-sweep
    /// at +32 ms). M3-106 hardening: a registry entry that cannot
    /// be read is retried, then reported and left untouched for a
    /// later launch — never mistaken for an empty legacy record
    /// (which revoked this launch's targets against a record that
    /// was not read, then retained the entry forever); transient
    /// file-sharing failures on entry read, rewrite, removal and
    /// the scanning of stale `.tmp-<writer>` siblings a killed
    /// helper left mid-write are retried with backoff; the write
    /// path never removes an entry before renaming its
    /// replacement over it; and stale temporaries are swept
    /// before entries (M3-106 fix round), so a base retired in
    /// this pass cannot be resurrected by its temporary. An
    /// orphaned temporary is promoted only after its completeness
    /// trailer validates; incomplete temporaries are quarantined
    /// and reported.
    unsafe fn sweep_stale_grants(targets: &[GrantTarget]) {
        let dir = live_registry_dir();
        let sweeping_pid = std::process::id();
        // Sweep temporaries first, then rescan entries, so a
        // temporary belonging to a base retired later in this
        // launch is already gone and a complete orphan promoted
        // to its entry name is swept in the same launch.
        let temps_swept = sweep_registry_temps(&dir, sweeping_pid, &pid_alive, &mut |line| {
            report_line(line)
        });
        let Ok(read) = std::fs::read_dir(&dir) else {
            if temps_swept > 0 {
                trace(&format!(
                    "sweep: 0 stale entries scanned, 0 retired, 0 retained, {temps_swept} stale temps swept"
                ));
            }
            return; // First launch on this machine: nothing to sweep.
        };
        let mut names: Vec<String> = read
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        let mut swept = 0u32;
        let mut retired = 0u32;
        let mut retained_count = 0u32;
        for name in names {
            let Some((helper_pid, profile)) = parse_live_entry_file_name(&name) else {
                continue; // Not one of ours; leave it alone.
            };
            if !live_entry_is_stale(helper_pid, sweeping_pid, pid_alive(helper_pid)) {
                continue;
            }
            // The exact profile name lives in the file (the name
            // on disk is sanitised); fall back to the file name
            // for an unreadable or legacy entry. A read failure is
            // retried and, if it persists, reported and leaves the
            // entry untouched for a later launch — never treated
            // as an empty (legacy) record, which would revoke
            // against a record that was not actually read and
            // then retain the entry forever (M3-106).
            let contents = match registry_retry(
                || std::fs::read_to_string(dir.join(&name)),
                registry_backoff,
            ) {
                Ok(contents) => contents,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    // Another sweeper retired it first.
                    continue;
                }
                Err(e) => {
                    report_line(format!(
                        "spiral-sandbox-winlaunch: sweeping registry entry {name} could not be read: {e}"
                    ));
                    continue;
                }
            };
            let (file_profile, recorded) = parse_live_entry(&contents);
            let profile = if file_profile.is_empty() {
                profile.clone()
            } else {
                file_profile
            };
            swept += 1;
            // `DeriveAppContainerSidFromAppContainerName` derives
            // the SID deterministically from the name string
            // without consulting the profile store, so it also
            // succeeds after `DeleteAppContainerProfile` — the
            // revocations below are then no-ops and the entry
            // retires cleanly once covered (M3-48 fix round 2).
            let profile_wide = wide(std::ffi::OsStr::new(&profile));
            let sid = match DeriveAppContainerSidFromAppContainerName(PCWSTR(profile_wide.as_ptr()))
            {
                Ok(sid) => sid,
                Err(e) => {
                    // The name cannot name a profile at all: no
                    // SID was ever derived from it, so no grants
                    // can be revoked for it — only the entry
                    // remains to drop, and any profile of that
                    // name goes with it (best-effort).
                    trace(&format!("sweep derive for {profile} skipped: {e}"));
                    delete_appcontainer_profile(&profile);
                    match registry_retry(
                        || std::fs::remove_file(dir.join(&name)),
                        registry_backoff,
                    ) {
                        Ok(()) => {}
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                        Err(e) => report_line(format!(
                            "spiral-sandbox-winlaunch: sweeping registry entry {name} could not be removed: {e}"
                        )),
                    }
                    continue;
                }
            };
            let (revoke_list, fully_covered, uncovered) = if recorded.is_empty() {
                // Legacy entry with no recorded objects: clean
                // this launch's targets, but retain the entry and
                // profile — the objects it may also have granted
                // are unknowable, so retiring it could strand
                // grants no later launch can find.
                (targets.to_vec(), false, recorded.clone())
            } else {
                sweep_plan(&recorded, targets, &recorded_path_is_missing)
            };
            let mut revoke_ok: Vec<bool> = Vec::with_capacity(revoke_list.len());
            for target in &revoke_list {
                match revoke_one(target, sid) {
                    Ok(()) => revoke_ok.push(true),
                    Err(e) => {
                        // Held in the diagnostic buffer, not
                        // written now (M3-48 fix round 4): this
                        // sweep runs before readiness, while the
                        // parent is not draining stderr, so one
                        // report per failed target over a large
                        // backlog could fill the pipe and block
                        // the helper before it ever signals
                        // ready. The report is emitted after the
                        // ready file, unchanged.
                        report_line(format!(
                            "spiral-sandbox-winlaunch: sweeping grant on {} for dead profile {profile} failed: {e}",
                            target.path.display()
                        ));
                        revoke_ok.push(false);
                    }
                }
            }
            let all = revoke_ok.iter().all(|ok| *ok);
            local_free(sid.0);
            if all && fully_covered {
                retired += 1;
                delete_appcontainer_profile(&profile);
                match registry_retry(
                    || std::fs::remove_file(dir.join(&name)),
                    registry_backoff,
                ) {
                    Ok(()) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => report_line(format!(
                        "spiral-sandbox-winlaunch: swept registry entry {name} could not be removed: {e}"
                    )),
                }
            } else {
                retained_count += 1;
                // Keep only what this launch did not cover, plus
                // any target whose revocation failed, so later
                // launches stop re-fighting covered objects
                // (M3-48 fix rounds 2–3). The rewrite lands in
                // place at the dead entry's own file — writing
                // it under this helper's pid (the pre-fix-round-3
                // behaviour) left the dead record at full width
                // and leaked a new stray entry per sweep, so the
                // backlog grew instead of draining. A legacy
                // entry keeps its (empty) record untouched.
                if !recorded.is_empty() {
                    let kept =
                        sweep_retained_after(&recorded, &uncovered, &revoke_list, &revoke_ok);
                    if kept != recorded {
                        if let Err(e) = write_live_entry_at(&dir.join(&name), &profile, &kept) {
                            report_line(format!(
                                "spiral-sandbox-winlaunch: swept registry entry {name} rewrite failed: {e}"
                            ));
                        }
                    }
                }
            }
        }
        if swept > 0 || temps_swept > 0 {
            trace(&format!(
                "sweep: {swept} stale entries scanned, {retired} retired, {retained_count} retained, {temps_swept} stale temps swept"
            ));
        }
    }

    /// Best-effort AppContainer profile deletion, run once the
    /// confined child has exited (and on setup failure): per-spawn
    /// profile names are never reused, and deleting the profile
    /// retires its SID so no later spawn can inherit this spawn's
    /// ACL grants. Failure is traced, never fatal: the child is
    /// already gone, and an orphaned profile grants nothing new.
    unsafe fn delete_appcontainer_profile(name: &str) {
        let name_wide = wide(std::ffi::OsStr::new(name));
        if let Err(e) = DeleteAppContainerProfile(PCWSTR(name_wide.as_ptr())) {
            trace(&format!("DeleteAppContainerProfile({name}) skipped: {e}"));
        }
    }

    /// AppContainer token plus the profile SID (LocalFree'd by the
    /// caller once the child has been created; the token copies
    /// what it needs at creation time) and the grants this launch
    /// made, so the exit path can revoke exactly those (M3-48).
    struct AppContainerSetup {
        token: HANDLE,
        profile_sid: PSID,
        grants: Vec<GrantTarget>,
    }

    /// Prepare AppContainer process creation: first sweep any
    /// dead launch's residue from this launch's target objects,
    /// then profile (created with the reviewed capabilities under
    /// the per-spawn unique name the caller passes), scratch-root
    /// ACL grants for the AppContainer SID, traverse grants on
    /// ancestors of the scratch roots and the program, a
    /// read+execute grant on the program itself, and the
    /// AppContainer token built from SECURITY_CAPABILITIES via
    /// the dynamically resolved CreateAppContainerToken. Grants
    /// made are returned so the exit path revokes them (M3-48).
    unsafe fn setup_appcontainer(cfg: &Config) -> WinResult<AppContainerSetup> {
        trace("setup_appcontainer start");
        // One grant plan drives granting, exit revocation and
        // the sweep of dead launches' residue (M3-48): writable
        // roots get inheriting full control, readable roots
        // inheriting read+execute (the caller excludes writable
        // roots from --readable so this cannot downgrade a
        // writable grant), ancestors traverse only, and the
        // program read+execute. Ancestor grants are best-effort:
        // system directories (C:\Users, System32) cannot be
        // modified by the owning user but are Everyone-traversable
        // by default, so a refused traverse grant there changes
        // nothing beyond defaults (the child-process probes verify
        // the net effect). The root grants and the program grant
        // are fatal: a launch whose program grant could not be
        // added fails closed here instead of proceeding on
        // whatever default access the binary happens to carry
        // (fix round 5 — with the program grant best-effort, a
        // full access list on the binary was skipped and the
        // launch succeeded through inherited default entries).
        let targets = grant_targets(
            &cfg.writable_dirs,
            &cfg.readable_dirs,
            &PathBuf::from(&cfg.program),
            GrantRights {
                full: FILE_ALL_ACCESS.0,
                read_execute: FILE_GENERIC_READ.0 | FILE_GENERIC_EXECUTE.0,
                traverse: FILE_TRAVERSE.0,
            },
        );
        sweep_stale_grants(&targets);
        // Capability SID buffers (network capabilities only
        // when asked): internet client for routed destinations
        // plus private-network client/server for loopback and
        // LAN — internetClient alone does not reach loopback
        // (measured on `test-windows`, M3-08: the renderer's
        // fetch to 127.0.0.1 timed out under internetClient).
        let mut cap_bufs: Vec<Vec<u8>> = Vec::new();
        let mut cap_attrs: Vec<SID_AND_ATTRIBUTES> = Vec::new();
        if cfg.network_internet {
            for well_known in [
                WinCapabilityInternetClientSid,
                WinCapabilityPrivateNetworkClientServerSid,
            ] {
                // Sizing probe: with no buffer the call fails
                // with ERROR_INSUFFICIENT_BUFFER (0x8007007A)
                // and `size` set to the required length — that
                // outcome is the success path here, not an
                // error (found via the `test-windows` failure
                // in M3-08, where the network-allow renderer
                // spawn hit exactly it).
                let mut size: u32 = 0;
                match CreateWellKnownSid(well_known, None, None, &mut size) {
                    Ok(()) => {}
                    Err(e) if e.code().0 as u32 == 0x8007_007Au32 => {}
                    Err(e) => {
                        return Err(format!("CreateWellKnownSid sizing: {e}"));
                    }
                }
                let mut buf = vec![0u8; size as usize];
                let psid = PSID(buf.as_mut_ptr() as *mut std::ffi::c_void);
                CreateWellKnownSid(well_known, None, Some(psid), &mut size)
                    .map_err(|e| format!("CreateWellKnownSid: {e}"))?;
                cap_attrs.push(SID_AND_ATTRIBUTES {
                    Sid: psid,
                    Attributes: 0,
                });
                cap_bufs.push(buf);
            }
        }
        let name_wide = wide(std::ffi::OsStr::new(&cfg.appcontainer_name));
        let display_wide = wide(std::ffi::OsStr::new("Spiral renderer sandbox"));
        let desc_wide = wide(std::ffi::OsStr::new(
            "Spiral per-site renderer confinement (ADR 0028)",
        ));
        let profile_sid = match CreateAppContainerProfile(
            PCWSTR(name_wide.as_ptr()),
            PCWSTR(display_wide.as_ptr()),
            PCWSTR(desc_wide.as_ptr()),
            if cap_attrs.is_empty() {
                None
            } else {
                Some(cap_attrs.as_slice())
            },
        ) {
            Ok(sid) => sid,
            Err(e) if e.code().0 as u32 == 0x8007_00B7u32 => {
                // ERROR_ALREADY_EXISTS: a previous confined spawn
                // created the profile. Reuse it (its capability set
                // is whatever that first creation installed — the
                // token below is built from the same spec, and the
                // profile name is ours alone).
                DeriveAppContainerSidFromAppContainerName(PCWSTR(name_wide.as_ptr()))
                    .map_err(|e| format!("DeriveAppContainerSidFromAppContainerName: {e}"))?
            }
            Err(e) => return Err(format!("CreateAppContainerProfile: {e}")),
        };
        register_live_entry(&cfg.appcontainer_name, &targets);
        // From here on a failure must undo the grants already
        // made (and, when that undo succeeds, retire the profile
        // and registry entry): the phase runs as one closure so
        // every early return funnels into the same cleanup, and
        // a failed undo keeps profile + entry for the next
        // launch's sweep instead of stranding entries nobody
        // can derive a SID for (M3-48).
        let mut grants_made: Vec<GrantTarget> = Vec::new();
        let phase: WinResult<HANDLE> = (|| {
            // The confined program connects back to the browser over
            // a named pipe the browser created before spawning us;
            // the default pipe DACL does not grant this AppContainer
            // SID, so an AppContainer client connect is refused
            // (measured on `test-windows`, M3-08: "renderer did not
            // connect within 5s"). Grant read+write on the pipe
            // object now, before the child is resumed — fatal when
            // refused, since the spawn's IPC handshake depends on it.
            // Repeatable: the main channel and the socket broker
            // channel (M3-34) are separate pipes. Pipe grants are
            // per-launch objects the browser owns and closes, so
            // unlike the filesystem grants they need no revocation.
            for &handle_value in &cfg.grant_pipe_handles {
                // By-name security APIs reject pipes outright
                // (SE_FILE_OBJECT: ERROR_INVALID_PARAMETER;
                // SE_KERNEL_OBJECT: ERROR_BAD_PATHNAME — both
                // measured on `test-windows`), so the browser
                // passes its pipe server handle by value and we
                // duplicate + grant on the handle (see
                // `grant_pipe_handle_acl`).
                let owner_pid = cfg
                    .grant_pipe_owner_pid
                    .ok_or("--grant-pipe-handle requires --grant-pipe-owner-pid")?;
                grant_pipe_handle_acl(
                    handle_value,
                    owner_pid,
                    profile_sid,
                    FILE_GENERIC_READ.0 | FILE_GENERIC_WRITE.0,
                )?;
            }
            // Filesystem grants from the shared plan: fatal ones
            // (the roots and the program) fail the phase;
            // best-effort ones (the ancestors) are reported and
            // skipped, as the traverse grants always were. The
            // program itself needs read+execute: traverse on
            // ancestors is not enough, and a confined launch must
            // not proceed on default access the binary happens to
            // carry in place of the grant this launch added — so
            // a refused program grant fails the launch closed
            // (fix round 5) rather than letting process creation
            // decide on defaults.
            for target in &targets {
                match grant_one(target, profile_sid) {
                    Ok(()) => grants_made.push(target.clone()),
                    Err(e) if target.fatal => return Err(e),
                    Err(e) => {
                        // Buffered until readiness like every
                        // other pre-ready report (fix round 4):
                        // one line per skipped grant on the
                        // unread pipe could block setup before
                        // the ready file exists.
                        report_line(format!(
                            "spiral-sandbox-winlaunch: grant skipped for {}: {e}",
                            target.path.display()
                        ));
                    }
                }
            }
            // Narrow the registry entry to the grants actually
            // made, before the child runs (M3-48 fix round 2):
            // a refused best-effort grant left no entry, so a
            // killed helper must not be swept for it later.
            rewrite_live_entry(&cfg.appcontainer_name, &grants_made);
            let mut cap_token_attrs: Vec<SID_AND_ATTRIBUTES> = Vec::new();
            if cfg.network_internet {
                // Rebuild token-side capability entries pointing at
                // the same well-known SID buffers (kept alive in
                // cap_bufs).
                for buf in &mut cap_bufs {
                    cap_token_attrs.push(SID_AND_ATTRIBUTES {
                        Sid: PSID(buf.as_mut_ptr() as *mut std::ffi::c_void),
                        Attributes: 0,
                    });
                }
            }
            trace("setup_appcontainer grants done");
            let caps = SECURITY_CAPABILITIES {
                AppContainerSid: profile_sid,
                Capabilities: if cap_token_attrs.is_empty() {
                    std::ptr::null_mut()
                } else {
                    cap_token_attrs.as_mut_ptr()
                },
                CapabilityCount: cap_token_attrs.len() as u32,
                Reserved: 0,
            };
            let mut current: HANDLE = HANDLE::default();
            OpenProcessToken(
                GetCurrentProcess(),
                TOKEN_DUPLICATE | TOKEN_QUERY,
                &mut current,
            )
            .map_err(|e| format!("OpenProcessToken: {e}"))?;
            let mut token: HANDLE = HANDLE::default();
            let created = create_app_container_token(current, &caps, &mut token);
            let _ = CloseHandle(current);
            created?;
            trace("setup_appcontainer token created");
            Ok(token)
        })();
        match phase {
            Ok(token) => Ok(AppContainerSetup {
                token,
                profile_sid,
                grants: grants_made,
            }),
            Err(e) => {
                let revoked = revoke_grants(&grants_made, profile_sid);
                if revoked {
                    delete_appcontainer_profile(&cfg.appcontainer_name);
                    remove_live_entry(&cfg.appcontainer_name);
                } else {
                    trace(
                        "setup revocation incomplete; profile and registry entry left for the next launch's sweep",
                    );
                }
                local_free(profile_sid.0);
                Err(e)
            }
        }
    }

    pub(super) fn run() -> ExitCode {
        let cfg = match parse_args() {
            Ok(cfg) => cfg,
            Err(err) => {
                eprintln!("spiral-sandbox-winlaunch: {err}");
                return ExitCode::from(64);
            }
        };
        match run_inner(&cfg) {
            // Child exit codes are full u32 values on Windows;
            // ExitCode only carries u8, so exit the supervisor
            // process directly with the child's code.
            Ok(code) => std::process::exit(code as i32),
            Err(message) => fail(&cfg, message),
        }
    }

    fn run_inner(cfg: &Config) -> Result<u32, String> {
        // `jobonly` is a diagnostic mode for reproducing the ADR
        // 0028 probe-gate evidence; it does not confine writes or
        // network traffic. Refuse it unless explicitly enabled.
        if cfg.mode == Mode::JobOnly
            && std::env::var("SPIRAL_WINLAUNCH_ALLOW_JOBONLY").as_deref() != Ok("1")
        {
            return Err(
                "jobonly diagnostic mode is disabled (it does not confine writes or network); \
                 set SPIRAL_WINLAUNCH_ALLOW_JOBONLY=1 to use it for probe reproduction"
                    .to_string(),
            );
        }
        unsafe {
            let job = create_job(cfg)?;
            match cfg.mode {
                Mode::JobOnly => {
                    let token = restricted_token(cfg).inspect_err(|_| {
                        let _ = CloseHandle(job);
                    })?;
                    let result = spawn_suspended(cfg, Some(token), job);
                    let _ = CloseHandle(token);
                    let _ = CloseHandle(job);
                    result
                }
                Mode::AppContainer => {
                    // Setup failure cleans up its own grants,
                    // profile and registry entry (see
                    // `setup_appcontainer`); only the job handle
                    // is ours to close here.
                    let setup = setup_appcontainer(cfg).inspect_err(|_| {
                        let _ = CloseHandle(job);
                    })?;
                    let result = spawn_suspended(cfg, Some(setup.token), job);
                    let _ = CloseHandle(setup.token);
                    // The child has exited (or never started):
                    // revoke this launch's entries while the SID
                    // buffer is still alive, then retire the
                    // profile and registry entry (M3-48). A
                    // failed revocation keeps both so the next
                    // launch's sweep can find the SID and retry;
                    // it never masks the child's result.
                    let revoked = revoke_grants(&setup.grants, setup.profile_sid);
                    if revoked {
                        delete_appcontainer_profile(&cfg.appcontainer_name);
                        remove_live_entry(&cfg.appcontainer_name);
                    } else {
                        report_line(format!(
                            "spiral-sandbox-winlaunch: some grants for {} were not revoked; profile and registry entry left for the next launch's sweep",
                            cfg.appcontainer_name
                        ));
                    }
                    local_free(setup.profile_sid.0);
                    let _ = CloseHandle(job);
                    result
                }
            }
        }
    }

    unsafe fn spawn_suspended(
        cfg: &Config,
        token: Option<HANDLE>,
        job: HANDLE,
    ) -> Result<u32, String> {
        use windows::Win32::System::Threading::{
            CreateProcessAsUserW, GetExitCodeProcess, ResumeThread, TerminateProcess,
            WaitForSingleObject, CREATE_SUSPENDED, STARTUPINFOW,
        };
        let mut cmdline_string = quote_arg(&cfg.program);
        for arg in &cfg.program_args {
            cmdline_string.push(' ');
            cmdline_string.push_str(&quote_arg(arg));
        }
        let mut cmdline_wide: Vec<u16> = cmdline_string
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let program_wide = wide(cfg.program.as_os_str());
        let cwd_wide: Vec<u16> = match &cfg.cwd {
            Some(dir) => wide(dir.as_os_str()),
            None => Vec::new(),
        };
        let startup = STARTUPINFOW {
            cb: std::mem::size_of::<STARTUPINFOW>() as u32,
            ..Default::default()
        };
        let creation_flags = CREATE_SUSPENDED;
        let mut pi = PROCESS_INFORMATION::default();
        let res = CreateProcessAsUserW(
            token,
            PCWSTR(program_wide.as_ptr()),
            Some(PWSTR(cmdline_wide.as_mut_ptr())),
            None,
            None,
            true,
            creation_flags,
            None,
            if cwd_wide.is_empty() {
                PCWSTR::null()
            } else {
                PCWSTR(cwd_wide.as_ptr())
            },
            &startup,
            &mut pi,
        );
        if let Err(e) = res {
            return Err(format!(
                "CreateProcessAsUserW({}): {e}",
                cfg.program.to_string_lossy()
            ));
        }
        if let Err(e) = AssignProcessToJobObject(job, pi.hProcess) {
            let _ = TerminateProcess(pi.hProcess, 1);
            let _ = CloseHandle(pi.hThread);
            let _ = CloseHandle(pi.hProcess);
            return Err(format!("AssignProcessToJobObject: {e}"));
        }
        trace("spawn_suspended created+assigned, writing ready");
        if let Err(e) = write_ready(cfg, &format!("OK {}\n", pi.dwProcessId)) {
            // Never resume a child the parent was not told about:
            // the parent would wait 120s for a ready file that failed
            // to publish, then kill the helper. Terminate instead and
            // let the Err path publish the failure.
            let _ = TerminateProcess(pi.hProcess, 1);
            let _ = CloseHandle(pi.hThread);
            let _ = CloseHandle(pi.hProcess);
            return Err(format!("signalling readiness: {e}"));
        }
        // The ready file is published, so the parent starts
        // draining this helper's stderr pipe now: emit every
        // diagnostic held back during setup (the sweep's
        // per-target traces and failure reports included)
        // before resuming the child (M3-48 fix round 4). The
        // flush can only block until the parent's drain thread
        // reads, never on an unread pipe.
        flush_diagnostics();
        ResumeThread(pi.hThread);
        WaitForSingleObject(pi.hProcess, u32::MAX);
        let mut code: u32 = 0;
        let _ = GetExitCodeProcess(pi.hProcess, &mut code);
        let _ = CloseHandle(pi.hThread);
        let _ = CloseHandle(pi.hProcess);
        Ok(code)
    }
}
