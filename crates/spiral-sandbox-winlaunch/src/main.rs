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

#[cfg(windows)]
mod win {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStrExt;
    use std::path::{Path, PathBuf};
    use std::process::ExitCode;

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
        GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_DUP_HANDLE, PROCESS_INFORMATION,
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

    fn trace(message: &str) {
        if std::env::var_os("SPIRAL_WINLAUNCH_DEBUG").is_some() {
            // Elapsed time is stamped here because the parent
            // forwards this pipe only once the child is running.
            static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
            let elapsed = START.get_or_init(std::time::Instant::now).elapsed();
            eprintln!(
                "spiral-sandbox-winlaunch[trace] +{}ms: {message}",
                elapsed.as_millis()
            );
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
        eprintln!("spiral-sandbox-winlaunch: {message}");
        let _ = write_ready(cfg, &format!("ERR {message}\n"));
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

    /// Add one inheriting ALLOW ACE for `sid` to `dir` and to
    /// everything already below it.
    ///
    /// `SetNamedSecurityInfoW` walks the whole subtree to refresh
    /// inherited entries, so its cost grows with the contents (even
    /// for an ACE that does not inherit). Use it only on the scratch
    /// and profile roots; ancestors and the program go through
    /// [`grant_object_only`].
    unsafe fn grant_acl(dir: &Path, sid: PSID, rights: u32, inheritance: u32) -> WinResult<()> {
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

    /// Grant `rights` to `sid` on an already-open handle's DACL
    /// (the handle-based form of [`grant_acl`], for objects the
    /// by-name APIs reject — named pipes: `SE_FILE_OBJECT` by
    /// name fails `ERROR_INVALID_PARAMETER`, `SE_KERNEL_OBJECT`
    /// by name fails `ERROR_BAD_PATHNAME`; measured on
    /// `test-windows`, M3-08).
    unsafe fn grant_dacl_on_handle(handle: HANDLE, sid: PSID, rights: u32) -> WinResult<()> {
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

    /// Add one non-inheriting ALLOW ACE for `sid` to `path` itself.
    /// Constant cost: nothing below `path` is visited (M3-35).
    unsafe fn grant_object_only(path: &Path, sid: PSID, rights: u32) -> WinResult<()> {
        trace(&format!("grant_object_only {}", path.display()));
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
        let result = grant_dacl_on_handle(handle, sid, rights)
            .map_err(|e| format!("{}: {e}", path.display()));
        let _ = CloseHandle(handle);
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
        let result = grant_dacl_on_handle(dup, sid, rights);
        let _ = CloseHandle(dup);
        result
    }

    /// Best-effort traverse grant for one ancestor directory.
    ///
    /// Ancestors we cannot modify (`C:\Users` returns access
    /// denied for the owning user) are system directories whose
    /// default ACLs already permit Everyone traversal; a failed
    /// grant there does not widen or narrow the child's rights
    /// beyond defaults, and the child-process probes verify the
    /// net effect. The writable-root grant itself stays fatal.
    unsafe fn grant_traverse_best_effort(dir: &Path, sid: PSID) {
        if let Err(e) = grant_object_only(dir, sid, FILE_TRAVERSE.0) {
            eprintln!(
                "spiral-sandbox-winlaunch: traverse grant skipped for {}: {e}",
                dir.display()
            );
        }
    }
    /// Ancestors, excluding the drive root (Everyone-traversable; its DACL write stalls on CI — M3-15).
    fn ancestors_of(dir: &Path) -> Vec<PathBuf> {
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
    /// what it needs at creation time).
    struct AppContainerSetup {
        token: HANDLE,
        profile_sid: PSID,
    }

    /// Prepare AppContainer process creation: profile (created with
    /// the reviewed capabilities under the per-spawn unique name the
    /// caller passes), scratch-root ACL grants for the AppContainer
    /// SID, traverse grants on ancestors of the scratch roots and
    /// the program, a read+execute grant on the program itself, and
    /// the AppContainer token built from SECURITY_CAPABILITIES via
    /// the dynamically resolved CreateAppContainerToken.
    unsafe fn setup_appcontainer(cfg: &Config) -> WinResult<AppContainerSetup> {
        trace("setup_appcontainer start");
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
        // The confined program connects back to the browser over
        // a named pipe the browser created before spawning us;
        // the default pipe DACL does not grant this AppContainer
        // SID, so an AppContainer client connect is refused
        // (measured on `test-windows`, M3-08: "renderer did not
        // connect within 5s"). Grant read+write on the pipe
        // object now, before the child is resumed — fatal when
        // refused, since the spawn's IPC handshake depends on it.
        // Repeatable: the main channel and the socket broker
        // channel (M3-34) are separate pipes.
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
        // Filesystem grants: full control (inheriting to new files
        // and subdirectories: OBJECT_INHERIT_ACE|CONTAINER_INHERIT_ACE
        // = 0x3) on each writable root; traverse-only on every
        // ancestor of those roots and of the program so the
        // AppContainer token can reach them without gaining
        // read/list rights elsewhere.
        for dir in &cfg.writable_dirs {
            for anc in ancestors_of(dir) {
                grant_traverse_best_effort(&anc, profile_sid);
            }
            grant_acl(dir, profile_sid, FILE_ALL_ACCESS.0, 0x3)?;
        }
        // Readable-but-not-writable roots (the caller excludes
        // writable roots from --readable so this cannot downgrade
        // a writable grant): inheriting read+execute for the SID.
        for dir in &cfg.readable_dirs {
            for anc in ancestors_of(dir) {
                grant_traverse_best_effort(&anc, profile_sid);
            }
            grant_acl(
                dir,
                profile_sid,
                FILE_GENERIC_READ.0 | FILE_GENERIC_EXECUTE.0,
                0x3,
            )?;
        }
        let program_path = PathBuf::from(&cfg.program);
        if let Some(parent) = program_path.parent() {
            for anc in ancestors_of(parent) {
                grant_traverse_best_effort(&anc, profile_sid);
            }
            // Best-effort: system program dirs (System32) can't be
            // modified by the user but are Everyone-traversable by
            // default; the writable-root grant stays fatal.
            grant_traverse_best_effort(parent, profile_sid);
        }
        // The program itself needs read+execute for the AppContainer
        // SID: traverse on ancestors is not enough, and binaries in
        // user directories (including CI workspaces) carry no
        // default ALL APPLICATION PACKAGES / Everyone RX grant, so
        // CreateProcessAsUserW would fail access-denied. Best-effort
        // for the same System32 reason as the traverse grants.
        if let Err(e) = grant_object_only(
            &program_path,
            profile_sid,
            FILE_GENERIC_READ.0 | FILE_GENERIC_EXECUTE.0,
        ) {
            trace(&format!("program RX grant skipped: {e}"));
        }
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
        if let Err(e) = created {
            local_free(profile_sid.0);
            return Err(e);
        }
        trace("setup_appcontainer token created");
        Ok(AppContainerSetup { token, profile_sid })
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
                    let setup = setup_appcontainer(cfg).inspect_err(|_| {
                        delete_appcontainer_profile(&cfg.appcontainer_name);
                        let _ = CloseHandle(job);
                    })?;
                    let result = spawn_suspended(cfg, Some(setup.token), job);
                    let _ = CloseHandle(setup.token);
                    local_free(setup.profile_sid.0);
                    delete_appcontainer_profile(&cfg.appcontainer_name);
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
        ResumeThread(pi.hThread);
        WaitForSingleObject(pi.hProcess, u32::MAX);
        let mut code: u32 = 0;
        let _ = GetExitCodeProcess(pi.hProcess, &mut code);
        let _ = CloseHandle(pi.hThread);
        let _ = CloseHandle(pi.hProcess);
        Ok(code)
    }
}
