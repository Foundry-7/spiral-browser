//! `spiral-sandbox-probe` — confined-child probe for the Windows
//! applicator tests (ADR 0028).
//!
//! Deliberately tiny and std-only: the integration tests spawn this
//! binary under `spiral-sandbox::spawn_confined` (and unsandboxed as
//! control) and assert on exit codes plus filesystem/listener side
//! effects, mirroring the macOS `spawn.rs` tests that use `/bin/sh`.
//!
//! Modes:
//! - `write <path>` — write a file at `<path>`; exit 0 on success,
//!   3 if the write was refused.
//! - `connect <host> <port>` — `TcpStream::connect_timeout` (3s) to
//!   the loopback listener; exit 0 if connected, 4 otherwise.
//! - `exec-child <program> [args...]` — spawn a child program and
//!   wait; exit 0 if the child spawned and exited 0, 5 if the spawn
//!   itself failed, 6 if the child exited non-zero.
//! - `echo [text]` — print text (or `probe-ok`); always exit 0.
//! - `sleep <ms>` — sleep that many milliseconds, then exit 0.
//!   Keeps a confined child alive while a test kills its
//!   supervisor (M3-48 killed-helper sweep).

use std::io::Write;
use std::net::{SocketAddr, TcpStream};
use std::process::{Command, ExitCode};
use std::time::Duration;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("write") => match args.get(1) {
            Some(path) => match std::fs::write(path, b"probe\n") {
                Ok(()) => ExitCode::SUCCESS,
                Err(err) => {
                    eprintln!("write refused: {err}");
                    ExitCode::from(3)
                }
            },
            None => ExitCode::from(64),
        },
        Some("connect") => {
            let (Some(host), Some(port)) = (args.get(1), args.get(2)) else {
                return ExitCode::from(64);
            };
            let addr: SocketAddr = match format!("{host}:{port}").parse() {
                Ok(addr) => addr,
                Err(err) => {
                    eprintln!("bad address: {err}");
                    return ExitCode::from(64);
                }
            };
            match TcpStream::connect_timeout(&addr, Duration::from_secs(3)) {
                Ok(_stream) => ExitCode::SUCCESS,
                Err(err) => {
                    eprintln!("connect refused: {err}");
                    ExitCode::from(4)
                }
            }
        }
        Some("exec-child") => {
            let Some(program) = args.get(1) else {
                return ExitCode::from(64);
            };
            match Command::new(program).args(&args[2..]).status() {
                Ok(status) if status.success() => ExitCode::SUCCESS,
                Ok(_status) => ExitCode::from(6),
                Err(err) => {
                    eprintln!("exec-child spawn failed: {err}");
                    ExitCode::from(5)
                }
            }
        }
        #[cfg(windows)]
        Some("token") => {
            let (is_ac, sid_text) = token_facts();
            println!("is_app_container={is_ac} appcontainer_sid={sid_text}");
            ExitCode::SUCCESS
        }
        #[cfg(windows)]
        Some("token-check") => {
            // Exit 0 iff this process really is an AppContainer
            // process (the applicator tests assert on this rather
            // than on printed output, which spawn_confined inherits).
            let (is_ac, _sid) = token_facts();
            if is_ac == 1 {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(7)
            }
        }
        Some("sleep") => match args.get(1).and_then(|s| s.parse::<u64>().ok()) {
            Some(ms) => {
                std::thread::sleep(Duration::from_millis(ms));
                ExitCode::SUCCESS
            }
            None => ExitCode::from(64),
        },
        Some("echo") => {
            let text = args.get(1).map_or("probe-ok", String::as_str);
            let mut stdout = std::io::stdout().lock();
            let _ = writeln!(stdout, "{text}");
            ExitCode::SUCCESS
        }
        _ => ExitCode::from(64),
    }
}

/// `(is_app_container, appcontainer_sid)` for this process via
/// `GetTokenInformation` (Windows only; the probe's token modes).
#[cfg(windows)]
fn token_facts() -> (u32, String) {
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Security::{
        GetTokenInformation, TokenAppContainerSid, TokenIsAppContainer, TOKEN_QUERY,
    };
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    unsafe {
        let mut token: HANDLE = HANDLE::default();
        let _ = OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token);
        let mut is_ac: u32 = 0;
        let mut len: u32 = 0;
        let _ = GetTokenInformation(
            token,
            TokenIsAppContainer,
            Some(&mut is_ac as *mut u32 as *mut std::ffi::c_void),
            4,
            &mut len,
        );
        let mut sid_len: u32 = 0;
        let _ = GetTokenInformation(token, TokenAppContainerSid, None, 0, &mut sid_len);
        let mut buf = vec![0u8; sid_len as usize];
        let sid_text = if sid_len > 0 {
            let ok = GetTokenInformation(
                token,
                TokenAppContainerSid,
                Some(buf.as_mut_ptr() as *mut std::ffi::c_void),
                sid_len,
                &mut sid_len,
            );
            if ok.is_ok() {
                // TOKEN_APPCONTAINER_INFORMATION: PSID pointer first.
                // A null pointer (non-AppContainer token) has no SID
                // to convert; ConvertSidToStringSidW on null is not
                // a defined call.
                let sid_ptr = *(buf.as_ptr() as *const *mut std::ffi::c_void);
                if sid_ptr.is_null() {
                    "none".to_string()
                } else {
                    let sid = windows::Win32::Security::PSID(sid_ptr);
                    let mut pw = windows::core::PWSTR::null();
                    let conv = windows::Win32::Security::Authorization::ConvertSidToStringSidW(
                        sid, &mut pw,
                    );
                    if conv.is_err() || pw.0.is_null() {
                        "convert-error".to_string()
                    } else {
                        let mut units = Vec::new();
                        let mut i = 0usize;
                        loop {
                            let u = *pw.0.add(i);
                            if u == 0 {
                                break;
                            }
                            units.push(u);
                            i += 1;
                        }
                        let text = String::from_utf16_lossy(&units);
                        let _ = windows::Win32::Foundation::LocalFree(Some(
                            windows::Win32::Foundation::HLOCAL(pw.0 as *mut std::ffi::c_void),
                        ));
                        text
                    }
                }
            } else {
                "error".to_string()
            }
        } else {
            "none".to_string()
        };
        let _ = windows::Win32::Foundation::CloseHandle(token);
        (is_ac, sid_text)
    }
}
