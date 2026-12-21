//! Linux confinement supervisor for `spawn_confined` (M3-08,
//! ADR 0037): the Landlock/seccomp counterpart of macOS
//! `sandbox-exec` and of the Windows `spiral-sandbox-winlaunch`
//! helper.
//!
//! Shape: the browser-side `spawn_confined` spawns this binary
//! with the profile rendered as CLI flags; the supervisor
//! restricts *itself* (Landlock `restrict_self`, then the
//! seccomp filter), writes `OK` to the ready file, and execs
//! the confined program — so the `Child` handle the browser
//! holds is the confined program's own pid, and killing it
//! kills the program (there is no supervisor left to orphan).
//! Any failure before the exec writes `ERR <reason>` to the
//! ready file (when its path is known) and exits non-zero
//! without execing anything: fail-closed, never unconfined.
//!
//! Supervisor-exec (rather than fork + `pre_exec` in the
//! parent) is what keeps this workspace at zero `unsafe`:
//! `std::os::unix::process::CommandExt::pre_exec` is an unsafe
//! API, while everything used here (`landlock`'s safe wrapper,
//! `seccompiler::apply_filter`, `CommandExt::exec`) is safe.
//! The price — `execve` cannot be seccomp-denied because the
//! supervisor's own exec is the transition — is recorded in
//! ADR 0037: post-exec execs are gated by Landlock `Execute`
//! grants (program path plus loader runtime directories only).

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("spiral-sandbox-linuxlaunch is Linux-only");
    std::process::exit(1);
}

#[cfg(target_os = "linux")]
fn main() {
    linux_main();
}

#[cfg(target_os = "linux")]
mod linux {
    use std::collections::BTreeMap;
    use std::ffi::OsString;
    use std::os::unix::process::CommandExt;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    use landlock::{
        Access, AccessFs, AccessNet, CompatLevel, Compatible, PathBeneath, PathFd, Ruleset,
        RulesetAttr, RulesetCreatedAttr, RulesetStatus, ABI,
    };
    use seccompiler::{
        BpfProgram, SeccompAction, SeccompCmpArgLen, SeccompCmpOp, SeccompCondition, SeccompFilter,
        SeccompRule,
    };
    use spiral_sandbox::confinement::linux::{render_landlock, seccomp_spec, AccessRight};
    use spiral_sandbox::confinement::{ConfinementProfile, NetworkAccess};

    /// Supervisor system-runtime paths: the dynamic loader and
    /// libc/libSystem equivalents a Rust program needs before
    /// its own code runs, plus the standard device fds.
    /// (Resolver config files are separate, below, gated on
    /// network-allow.) Distro-dependent candidates are filtered by
    /// existence; profile paths (below) are not optional.
    /// Directories get read+execute rights (the loader maps
    /// `ld.so` and shared libraries from them); executables in
    /// them are shared libraries, not programs — `/usr/bin` is
    /// deliberately absent, so exec of system programs stays
    /// denied by the handled `Execute` right.
    const SYSTEM_READ_DIRS: &[&str] = &[
        "/usr/lib",
        "/lib",
        "/lib64",
        "/usr/lib64",
        "/usr/lib/x86_64-linux-gnu",
        "/usr/lib/aarch64-linux-gnu",
        "/proc/self",
    ];
    const SYSTEM_READ_FILES: &[&str] = &["/etc/ld.so.cache", "/dev/urandom"];
    /// Resolver configuration files. Granted only under a
    /// network-allow profile (the renderer host profile,
    /// whose fetch path resolves names): the network-deny
    /// renderer preset must not gain reads its macOS form
    /// denies (`confined_renderer` asserts `/etc/hosts` read
    /// failure under the preset — review round 2, M3-08).
    const SYSTEM_RESOLVER_FILES: &[&str] =
        &["/etc/resolv.conf", "/etc/hosts", "/etc/nsswitch.conf"];

    struct Args {
        ready_file: Option<PathBuf>,
        readable_dirs: Vec<PathBuf>,
        writable_dirs: Vec<PathBuf>,
        ipc_sockets: Vec<PathBuf>,
        network: NetworkAccess,
        allow_child_processes: bool,
        program_profile_path: Option<PathBuf>,
        program: PathBuf,
        program_args: Vec<OsString>,
    }

    fn parse_args() -> Result<Args, String> {
        let mut ready_file = None;
        let mut readable_dirs = Vec::new();
        let mut writable_dirs = Vec::new();
        let mut ipc_sockets = Vec::new();
        let mut network = NetworkAccess::Deny;
        let mut allow_child_processes = false;
        let mut program_profile_path = None;
        let mut positional: Vec<OsString> = Vec::new();
        let mut iter = std::env::args_os().skip(1);
        while let Some(arg) = iter.next() {
            match arg.to_str() {
                Some("--") => {
                    positional.extend(iter.by_ref());
                    break;
                }
                Some("--ready-file") => {
                    ready_file = Some(PathBuf::from(next(&mut iter, "--ready-file")?));
                }
                Some("--readable") => {
                    readable_dirs.push(PathBuf::from(next(&mut iter, "--readable")?));
                }
                Some("--writable") => {
                    writable_dirs.push(PathBuf::from(next(&mut iter, "--writable")?));
                }
                Some("--ipc-socket") => {
                    ipc_sockets.push(PathBuf::from(next(&mut iter, "--ipc-socket")?));
                }
                Some("--program") => {
                    program_profile_path = Some(PathBuf::from(next(&mut iter, "--program")?));
                }
                Some("--network") => {
                    network = match next(&mut iter, "--network")?.to_str() {
                        Some("allow") => NetworkAccess::Allow,
                        Some("deny") => NetworkAccess::Deny,
                        other => return Err(format!("invalid --network value {other:?}")),
                    };
                }
                Some("--children") => {
                    allow_child_processes = match next(&mut iter, "--children")?.to_str() {
                        Some("allow") => true,
                        Some("deny") => false,
                        other => return Err(format!("invalid --children value {other:?}")),
                    };
                }
                Some(other) if other.starts_with("--") => {
                    return Err(format!("unknown argument {other}"));
                }
                _ => positional.push(arg),
            }
        }
        let mut positional = positional.into_iter();
        let program = PathBuf::from(
            positional
                .next()
                .ok_or_else(|| "no program to confine".to_string())?,
        );
        Ok(Args {
            ready_file,
            readable_dirs,
            writable_dirs,
            ipc_sockets,
            network,
            allow_child_processes,
            program_profile_path,
            program,
            program_args: positional.collect(),
        })
    }

    fn next(iter: &mut impl Iterator<Item = OsString>, flag: &str) -> Result<OsString, String> {
        iter.next()
            .ok_or_else(|| format!("{flag} requires a value"))
    }

    /// Write the ready-file verdict. Best-effort: the parent
    /// also watches this process's exit, so a failed write
    /// still fails closed (exit without `OK`).
    fn write_ready(args: &Args, verdict: &str) {
        if let Some(path) = &args.ready_file {
            let _ = std::fs::write(path, format!("{verdict}\n"));
        }
    }

    fn bail(args: &Args, reason: &str) -> ! {
        write_ready(args, &format!("ERR {reason}"));
        eprintln!("spiral-sandbox-linuxlaunch: refusing to spawn unconfined: {reason}");
        std::process::exit(1);
    }

    fn access_fs_flag(right: AccessRight) -> Option<AccessFs> {
        // `ResolveUnix` is handled by intersection with the
        // running kernel's ABI set in `rule_flags`; naming the
        // `AccessFs` variant unconditionally is fine because
        // the crate's enum covers every ABI it knows.
        Some(match right {
            AccessRight::Execute => AccessFs::Execute,
            AccessRight::WriteFile => AccessFs::WriteFile,
            AccessRight::ReadFile => AccessFs::ReadFile,
            AccessRight::ReadDir => AccessFs::ReadDir,
            AccessRight::RemoveDir => AccessFs::RemoveDir,
            AccessRight::RemoveFile => AccessFs::RemoveFile,
            AccessRight::MakeChar => AccessFs::MakeChar,
            AccessRight::MakeDir => AccessFs::MakeDir,
            AccessRight::MakeReg => AccessFs::MakeReg,
            AccessRight::MakeSock => AccessFs::MakeSock,
            AccessRight::MakeFifo => AccessFs::MakeFifo,
            AccessRight::MakeBlock => AccessFs::MakeBlock,
            AccessRight::MakeSym => AccessFs::MakeSym,
            AccessRight::Refer => AccessFs::Refer,
            AccessRight::Truncate => AccessFs::Truncate,
            AccessRight::ResolveUnix => AccessFs::ResolveUnix,
        })
    }

    fn rule_flags(
        rights: &[AccessRight],
        supported: landlock::BitFlags<AccessFs>,
    ) -> Option<landlock::BitFlags<AccessFs>> {
        let mut flags = landlock::BitFlags::EMPTY;
        for right in rights {
            if let Some(flag) = access_fs_flag(*right) {
                flags |= flag;
            }
        }
        let flags = flags & supported;
        if flags.is_empty() {
            None
        } else {
            Some(flags)
        }
    }

    fn syscall_nr(name: &str) -> Result<i64, String> {
        Ok(match name {
            "init_module" => libc::SYS_init_module,
            "finit_module" => libc::SYS_finit_module,
            "delete_module" => libc::SYS_delete_module,
            "mount" => libc::SYS_mount,
            "umount2" => libc::SYS_umount2,
            "pivot_root" => libc::SYS_pivot_root,
            "move_mount" => libc::SYS_move_mount,
            "open_tree" => libc::SYS_open_tree,
            "ptrace" => libc::SYS_ptrace,
            "process_vm_readv" => libc::SYS_process_vm_readv,
            "process_vm_writev" => libc::SYS_process_vm_writev,
            "reboot" => libc::SYS_reboot,
            "swapon" => libc::SYS_swapon,
            "swapoff" => libc::SYS_swapoff,
            "open_by_handle_at" => libc::SYS_open_by_handle_at,
            "kexec_load" => libc::SYS_kexec_load,
            "kexec_file_load" => libc::SYS_kexec_file_load,
            "setns" => libc::SYS_setns,
            "bpf" => libc::SYS_bpf,
            "perf_event_open" => libc::SYS_perf_event_open,
            "userfaultfd" => libc::SYS_userfaultfd,
            "execveat" => libc::SYS_execveat,
            "clone3" => libc::SYS_clone3,
            "fork" => libc::SYS_fork,
            "vfork" => libc::SYS_vfork,
            "unshare" => libc::SYS_unshare,
            other => return Err(format!("unknown syscall in seccomp spec: {other}")),
        } as i64)
    }

    fn build_and_apply(
        rules: BTreeMap<i64, Vec<SeccompRule>>,
        match_action: SeccompAction,
        arch: seccompiler::TargetArch,
    ) -> Result<(), String> {
        // `SeccompFilter::new(rules, mismatch_action,
        // match_action, arch)`: unmatched syscalls fall
        // through to Allow; matched syscalls take
        // `match_action`. (Getting this order backwards
        // would allow the deny list and EPERM everything
        // else — caught in cross-vendor review round 1.)
        let filter = SeccompFilter::new(rules, SeccompAction::Allow, match_action, arch)
            .map_err(|e| e.to_string())?;
        let program: BpfProgram = filter
            .try_into()
            .map_err(|e| format!("seccomp filter compile failed: {e:?}"))?;
        seccompiler::apply_filter(&program).map_err(|e| e.to_string())
    }

    fn install_seccomp(profile: &ConfinementProfile) -> Result<(), String> {
        let spec = seccomp_spec(profile);
        let mut rules: BTreeMap<i64, Vec<SeccompRule>> = BTreeMap::new();
        for name in &spec.denied_syscalls {
            // `clone3` is denied by a second stacked filter
            // returning ENOSYS (below), not EPERM.
            if *name == "clone3" {
                continue;
            }
            rules.insert(syscall_nr(name)?, Vec::new());
        }
        if !profile.allow_child_processes {
            // Thread creation is `clone` with CLONE_THREAD:
            // deny every other clone shape (ADR 0037).
            let thread_only = SeccompCondition::new(
                0,
                SeccompCmpArgLen::Dword,
                SeccompCmpOp::MaskedEq(libc::CLONE_THREAD as u64),
                0,
            )
            .map_err(|e| e.to_string())?;
            rules.insert(
                libc::SYS_clone as i64,
                vec![SeccompRule::new(vec![thread_only]).map_err(|e| e.to_string())?],
            );
        }
        if profile.network == NetworkAccess::Deny {
            // No INET sockets at all (AF_UNIX stays available
            // for the IPC channel). Belt to Landlock's TCP
            // handling, and the only network layer on kernels
            // below Landlock ABI v4.
            let inet = SeccompCondition::new(
                0,
                SeccompCmpArgLen::Dword,
                SeccompCmpOp::Eq,
                libc::AF_INET as u64,
            )
            .map_err(|e| e.to_string())?;
            let inet6 = SeccompCondition::new(
                0,
                SeccompCmpArgLen::Dword,
                SeccompCmpOp::Eq,
                libc::AF_INET6 as u64,
            )
            .map_err(|e| e.to_string())?;
            rules.insert(
                libc::SYS_socket as i64,
                vec![
                    SeccompRule::new(vec![inet]).map_err(|e| e.to_string())?,
                    SeccompRule::new(vec![inet6]).map_err(|e| e.to_string())?,
                ],
            );
        }
        let arch: seccompiler::TargetArch = std::env::consts::ARCH
            .try_into()
            .map_err(|_| format!("unsupported architecture {}", std::env::consts::ARCH))?;
        build_and_apply(rules, SeccompAction::Errno(libc::EPERM as u32), arch)?;
        if !profile.allow_child_processes {
            // glibc ≥2.34 `pthread_create` tries `clone3`
            // first and falls back to `clone` only on ENOSYS;
            // EPERM is fatal to thread creation. Deny `clone3`
            // with ENOSYS via a second stacked filter (kernel
            // filter stacking takes the most restrictive
            // action; `clone3` appears in no other filter, so
            // ENOSYS is unambiguous). Thread creation then
            // falls back to flag-filtered `clone` above.
            let mut clone3_rules: BTreeMap<i64, Vec<SeccompRule>> = BTreeMap::new();
            clone3_rules.insert(libc::SYS_clone3 as i64, Vec::new());
            build_and_apply(
                clone3_rules,
                SeccompAction::Errno(libc::ENOSYS as u32),
                arch,
            )?;
        }
        Ok(())
    }

    fn apply_landlock(profile: &ConfinementProfile) -> Result<(), String> {
        // The crate keeps its ABI query private; the stable
        // contract is HardRequirement over an explicit right
        // set. We pin the handled set at Landlock ABI v4
        // (Linux 6.7): on a newer kernel the v4 rights are all
        // supported (FullyEnforced, checked below); on an
        // older or Landlock-less kernel `handle_access`/`create`
        // errors and we refuse to spawn. Rights newer than v4
        // in the spec (only `ResolveUnix`, ABI v9) are dropped
        // by intersecting every rule with the handled set —
        // when `RESOLVE_UNIX` is unhandled the kernel governs
        // pathname-socket connect by `WriteFile`, which the
        // IPC-socket rule grants.
        let supported = AccessFs::from_all(ABI::V4);
        let mut ruleset = Ruleset::default()
            .set_compatibility(CompatLevel::HardRequirement)
            .handle_access(supported)
            .map_err(|e| {
                format!(
                    "Landlock ABI v4 filesystem rights unsupported on this kernel \
                     (Linux 6.7+ required): {e}"
                )
            })?;
        // Net rights are handled narrowly: with network
        // denied, both TCP bind and connect are handled with
        // no rules (denied); with network allowed, only bind
        // is handled (connect stays open for the renderer's
        // fetch path, listen stays denied). UDP rights are
        // left unhandled in both modes so DNS resolution
        // keeps working. Reaching this point means ABI v4
        // filesystem rights were accepted, so the v4 TCP
        // rights exist on this kernel.
        let net: landlock::BitFlags<AccessNet> = if profile.network == NetworkAccess::Allow {
            AccessNet::BindTcp.into()
        } else {
            AccessNet::BindTcp | AccessNet::ConnectTcp
        };
        ruleset = ruleset.handle_access(net).map_err(|e| e.to_string())?;
        let mut created = ruleset.create().map_err(|e| e.to_string())?;

        let spec = render_landlock(profile).map_err(|e| e.to_string())?;
        for rule in &spec.rules {
            let flags = match rule_flags(&rule.access, supported) {
                Some(flags) => flags,
                None => continue,
            };
            let fd = PathFd::new(&rule.path)
                .map_err(|e| format!("profile path {} unusable: {e}", rule.path.display()))?;
            created = created
                .add_rule(PathBeneath::new(fd, flags))
                .map_err(|e| e.to_string())?;
        }
        // System runtime paths (existing ones only).
        let read_flags = AccessFs::from_read(ABI::V4);
        for dir in SYSTEM_READ_DIRS {
            let path = Path::new(dir);
            if !path.is_dir() {
                continue;
            }
            if let Ok(fd) = PathFd::new(path) {
                created = created
                    .add_rule(PathBeneath::new(fd, read_flags))
                    .map_err(|e| e.to_string())?;
            }
        }
        let read_file = supported & AccessFs::ReadFile;
        let resolver_files: &[&str] = if profile.network == NetworkAccess::Allow {
            SYSTEM_RESOLVER_FILES
        } else {
            &[]
        };
        for file in SYSTEM_READ_FILES.iter().chain(resolver_files.iter()) {
            let path = Path::new(file);
            if !path.is_file() {
                continue;
            }
            if let Ok(fd) = PathFd::new(path) {
                created = created
                    .add_rule(PathBeneath::new(fd, read_file))
                    .map_err(|e| e.to_string())?;
            }
        }
        let dev_null = Path::new("/dev/null");
        if dev_null.exists() {
            if let Ok(fd) = PathFd::new(dev_null) {
                let flags = (AccessFs::ReadFile | AccessFs::WriteFile) & supported;
                created = created
                    .add_rule(PathBeneath::new(fd, flags))
                    .map_err(|e| e.to_string())?;
            }
        }

        let status = created.restrict_self().map_err(|e| e.to_string())?;
        if status.ruleset != RulesetStatus::FullyEnforced || !status.no_new_privs {
            return Err(format!(
                "Landlock ruleset not fully enforced (status {:?}, no_new_privs {}); \
                 refusing to spawn under-confined",
                status.ruleset, status.no_new_privs
            ));
        }
        Ok(())
    }

    pub(super) fn linux_main() {
        let args = match parse_args() {
            Ok(args) => args,
            Err(reason) => {
                eprintln!("spiral-sandbox-linuxlaunch: {reason}");
                std::process::exit(1);
            }
        };
        let profile = ConfinementProfile {
            readable_dirs: args.readable_dirs.clone(),
            writable_dirs: args.writable_dirs.clone(),
            network: args.network,
            allow_child_processes: args.allow_child_processes,
            program: Some(
                args.program_profile_path
                    .clone()
                    .unwrap_or_else(|| args.program.clone()),
            ),
            ipc_sockets: args.ipc_sockets.clone(),
            ipc_pipe_handles: Vec::new(),
            base_policy: Default::default(),
        };
        if let Err(reason) = profile.validate() {
            bail(&args, &reason.to_string());
        }
        if let Err(reason) = apply_landlock(&profile) {
            bail(&args, &reason);
        }
        if let Err(reason) = install_seccomp(&profile) {
            bail(&args, &reason);
        }
        write_ready(&args, "OK");
        let mut command = Command::new(&args.program);
        command.args(&args.program_args);
        let error = command.exec();
        eprintln!(
            "spiral-sandbox-linuxlaunch: failed to exec {}: {error}",
            args.program.display()
        );
        std::process::exit(127);
    }
}

#[cfg(target_os = "linux")]
use linux::linux_main;
