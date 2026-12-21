//! Winsock socket-handoff spike (Windows only).
//!
//! Question: does a TCP socket that a medium-integrity parent
//! connected to a loopback listener keep working after
//! `WSADuplicateSocketW` hands it to an AppContainer child (launched
//! through the real `spiral-sandbox-winlaunch`), including after a
//! firewall policy change forces WFP to reauthorise the flow?
//!
//! ```text
//! winsock-handoff-spike parent <winlaunch.exe> <none|internet> <exchange-dir>
//! winsock-handoff-spike child  <port> <exchange-dir>      (run by winlaunch)
//! ```
//!
//! Parent and child coordinate through files in the exchange dir
//! (written atomically via rename). Each phase result is one line,
//! `OK ...` or `ERR ...`; the parent prints a summary table and exits
//! non-zero if a critical phase (handoff, reauth, post-change
//! handoff) failed. See docs/research/2026-12-renderer-socket-broker.md.

#[cfg(not(windows))]
fn main() {
    eprintln!("winsock-handoff-spike: Windows only");
    std::process::exit(2);
}

#[cfg(windows)]
fn main() {
    let args: Vec<String> = std::env::args().collect();
    let code = match args.get(1).map(String::as_str) {
        Some("parent") if args.len() == 5 => win::parent(&args[2], &args[3], &args[4]),
        Some("child") if args.len() == 4 => win::child(&args[2], &args[3]),
        _ => {
            eprintln!("usage: parent <winlaunch> <none|internet> <dir> | child <port> <dir>");
            2
        }
    };
    std::process::exit(code);
}

#[cfg(windows)]
mod win {
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::os::windows::io::{AsRawSocket, FromRawSocket};
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::time::{Duration, Instant};

    use windows_sys::Win32::Networking::WinSock::{
        WSADuplicateSocketW, WSAGetLastError, WSASocketW, WSAStartup, WSADATA, WSAPROTOCOL_INFOW,
    };

    const FROM_PROTOCOL_INFO: i32 = -1;
    const WSA_FLAG_OVERLAPPED: u32 = 0x01;
    const INVALID_SOCKET: usize = !0;
    const PHASE_TIMEOUT: Duration = Duration::from_secs(60);

    fn log(who: &str, msg: &str) {
        eprintln!("[{who} +{:?}] {msg}", start().elapsed());
    }

    fn start() -> Instant {
        use std::sync::OnceLock;
        static START: OnceLock<Instant> = OnceLock::new();
        *START.get_or_init(Instant::now)
    }

    fn write_atomic(dir: &Path, name: &str, bytes: &[u8]) {
        let tmp = dir.join(format!("{name}.tmp"));
        std::fs::write(&tmp, bytes).expect("write tmp");
        std::fs::rename(&tmp, dir.join(name)).expect("rename");
    }

    fn wait_for(dir: &Path, name: &str, timeout: Duration) -> Option<Vec<u8>> {
        let deadline = Instant::now() + timeout;
        let path = dir.join(name);
        while Instant::now() < deadline {
            if let Ok(bytes) = std::fs::read(&path) {
                return Some(bytes);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        None
    }

    // ------------------------------------------------------------------
    // Parent (medium integrity: the "browser")
    // ------------------------------------------------------------------

    fn echo_server(listener: TcpListener) {
        for conn in listener.incoming() {
            let Ok(mut conn) = conn else { continue };
            std::thread::spawn(move || {
                let mut buf = [0u8; 1024];
                loop {
                    match conn.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            let mut reply = b"echo:".to_vec();
                            reply.extend_from_slice(&buf[..n]);
                            if conn.write_all(&reply).is_err() {
                                break;
                            }
                        }
                    }
                }
            });
        }
    }

    fn duplicate_for(stream: &TcpStream, pid: u32) -> Result<Vec<u8>, String> {
        // SAFETY: zeroed WSAPROTOCOL_INFOW is a valid out-parameter;
        // the socket handle is live for the call.
        unsafe {
            let mut info: WSAPROTOCOL_INFOW = std::mem::zeroed();
            let rc = WSADuplicateSocketW(stream.as_raw_socket() as usize, pid, &mut info);
            if rc != 0 {
                return Err(format!("WSADuplicateSocketW failed: WSA error {}", WSAGetLastError()));
            }
            let bytes = std::slice::from_raw_parts(
                (&info as *const WSAPROTOCOL_INFOW).cast::<u8>(),
                std::mem::size_of::<WSAPROTOCOL_INFOW>(),
            );
            Ok(bytes.to_vec())
        }
    }

    fn netsh(args: &[&str]) {
        let out = Command::new("netsh").args(["advfirewall", "firewall"]).args(args).output();
        match out {
            Ok(o) => log(
                "parent",
                &format!(
                    "netsh {}: {} {}",
                    args.join(" "),
                    o.status,
                    String::from_utf8_lossy(&o.stdout).trim()
                ),
            ),
            Err(e) => log("parent", &format!("netsh {} failed to run: {e}", args.join(" "))),
        }
    }

    fn handoff(dir: &Path, name: &str, port: u16, pid: u32) -> Result<(), String> {
        let conn = TcpStream::connect(("127.0.0.1", port))
            .map_err(|e| format!("parent connect failed: {e}"))?;
        let info = duplicate_for(&conn, pid)?;
        // Close the parent's descriptor straight away, as the real
        // broker must (shared-socket event semantics).
        drop(conn);
        write_atomic(dir, name, &info);
        log("parent", &format!("handed over {name} ({} bytes)", info.len()));
        Ok(())
    }

    fn result(dir: &Path, name: &str) -> String {
        match wait_for(dir, name, PHASE_TIMEOUT) {
            Some(b) => String::from_utf8_lossy(&b).trim().to_string(),
            None => "ERR no result from child (timeout)".to_string(),
        }
    }

    pub fn parent(winlaunch: &str, capability: &str, dir: &str) -> i32 {
        start();
        let dir = PathBuf::from(dir);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create exchange dir");
        let parent_exe = std::env::current_exe().expect("current exe");
        let exe_dir = parent_exe.parent().expect("exe dir").to_path_buf();
        // Launch the child from a renamed copy so WFP audit events
        // (Application Name) tell the browser-side and
        // renderer-side identities apart.
        let exe = exe_dir.join("winsock-handoff-child.exe");
        std::fs::copy(&parent_exe, &exe).expect("copy child exe");

        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind listener");
        let port = listener.local_addr().expect("addr").port();
        std::thread::spawn(move || echo_server(listener));
        log("parent", &format!("echo listener on 127.0.0.1:{port}, capability={capability}"));

        let ready = dir.join("ready");
        let name = format!("spiral.spike.handoff.{capability}.{}", std::process::id());
        let mut child = Command::new(winlaunch)
            .arg("--ready-file")
            .arg(&ready)
            .args(["--mode", "appcontainer", "--appcontainer-name", &name])
            .args(["--network-capability", capability])
            .args(["--max-processes", "none", "--kill-on-close", "1", "--breakaway-ok", "0"])
            .arg("--writable")
            .arg(&dir)
            .arg("--readable")
            .arg(&exe_dir)
            .arg("--cwd")
            .arg(&dir)
            .arg("--")
            .arg(&exe)
            .arg("child")
            .arg(port.to_string())
            .arg(&dir)
            .spawn()
            .expect("spawn winlaunch");

        let ready_line = match wait_for(&dir, "ready", Duration::from_secs(120)) {
            Some(b) => String::from_utf8_lossy(&b).trim().to_string(),
            None => {
                log("parent", "winlaunch never wrote the ready file");
                let _ = child.kill();
                return 1;
            }
        };
        log("parent", &format!("winlaunch ready: {ready_line}"));
        let Some(pid) = ready_line
            .strip_prefix("OK ")
            .and_then(|p| p.trim().parse::<u32>().ok())
        else {
            log("parent", "winlaunch refused to launch the child");
            let _ = child.wait();
            return 1;
        };

        let mut rows: Vec<(&str, bool, String)> = Vec::new();

        // Phase 1: control — the child's own connect.
        rows.push(("1 control: child connects itself", false, result(&dir, "control.txt")));

        // Phase 2: handoff.
        let r = match handoff(&dir, "proto1.bin", port, pid) {
            Ok(()) => result(&dir, "r1.txt"),
            Err(e) => format!("ERR {e}"),
        };
        rows.push(("2 handoff: parent-connected socket", true, r));

        // Phase 3: force reauthorization with loopback-scoped allow rules.
        let p = port.to_string();
        netsh(&["add", "rule", "name=spiral-spike-out", "dir=out", "action=allow", "protocol=TCP", "remoteip=127.0.0.1", &format!("remoteport={p}")]);
        netsh(&["add", "rule", "name=spiral-spike-in", "dir=in", "action=allow", "protocol=TCP", &format!("localport={p}")]);
        std::thread::sleep(Duration::from_secs(2));
        write_atomic(&dir, "go2", b"go");
        rows.push(("3 reauth: same socket after allow rules", true, result(&dir, "r2.txt")));

        // Phase 4: fresh handoff after the policy change.
        let r = match handoff(&dir, "proto3.bin", port, pid) {
            Ok(()) => result(&dir, "r3.txt"),
            Err(e) => format!("ERR {e}"),
        };
        rows.push(("4 handoff after policy change", true, r));

        // Phase 5: block rules (informational: does reauth fire at all,
        // and does Windows Firewall filter loopback?).
        netsh(&["add", "rule", "name=spiral-spike-block-out", "dir=out", "action=block", "protocol=TCP", "remoteip=127.0.0.1", &format!("remoteport={p}")]);
        netsh(&["add", "rule", "name=spiral-spike-block-in", "dir=in", "action=block", "protocol=TCP", &format!("localport={p}")]);
        std::thread::sleep(Duration::from_secs(2));
        write_atomic(&dir, "go4", b"go");
        rows.push(("5 block rules: existing sockets (info)", false, result(&dir, "r4.txt")));

        for rule in ["spiral-spike-out", "spiral-spike-in", "spiral-spike-block-out", "spiral-spike-block-in"] {
            netsh(&["delete", "rule", &format!("name={rule}")]);
        }
        write_atomic(&dir, "done", b"done");
        let status = child.wait().expect("wait winlaunch");
        log("parent", &format!("winlaunch exited: {status}"));

        println!("\n=== winsock handoff spike — capability={capability}, port={port} ===");
        let mut failed = false;
        for (label, critical, outcome) in &rows {
            let ok = outcome.starts_with("OK");
            if *critical && !ok {
                failed = true;
            }
            println!("{:<44} {:<5} {outcome}", label, if *critical { "[crit]" } else { "[info]" });
        }
        println!("LISTENER_PORT={port}");
        println!("VERDICT={}", if failed { "FAIL" } else { "PASS" });
        i32::from(failed)
    }

    // ------------------------------------------------------------------
    // Child (AppContainer: the "renderer")
    // ------------------------------------------------------------------

    fn socket_from_info(bytes: &[u8]) -> Result<std::net::TcpStream, String> {
        if bytes.len() != std::mem::size_of::<WSAPROTOCOL_INFOW>() {
            return Err(format!("protocol info is {} bytes", bytes.len()));
        }
        // SAFETY: the buffer is exactly one WSAPROTOCOL_INFOW written
        // by the parent; read_unaligned copes with Vec alignment.
        unsafe {
            let info: WSAPROTOCOL_INFOW = std::ptr::read_unaligned(bytes.as_ptr().cast());
            let s = WSASocketW(
                FROM_PROTOCOL_INFO,
                FROM_PROTOCOL_INFO,
                FROM_PROTOCOL_INFO,
                &info,
                0,
                WSA_FLAG_OVERLAPPED,
            );
            if s == INVALID_SOCKET {
                return Err(format!("WSASocketW(FROM_PROTOCOL_INFO) failed: WSA error {}", WSAGetLastError()));
            }
            Ok(std::net::TcpStream::from_raw_socket(s as u64))
        }
    }

    async fn round_trip(stream: &mut tokio::net::TcpStream, msg: &str) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let attempt = async {
            stream.write_all(msg.as_bytes()).await.map_err(|e| format!("write: {e}"))?;
            let mut buf = [0u8; 256];
            let n = stream.read(&mut buf).await.map_err(|e| format!("read: {e}"))?;
            let got = String::from_utf8_lossy(&buf[..n]).to_string();
            if got == format!("echo:{msg}") {
                Ok(got)
            } else {
                Err(format!("unexpected reply {got:?}"))
            }
        };
        match tokio::time::timeout(Duration::from_secs(10), attempt).await {
            Ok(Ok(got)) => format!("OK {got}"),
            Ok(Err(e)) => format!("ERR {e}"),
            Err(_) => "ERR timed out after 10s".to_string(),
        }
    }

    fn adopt(dir: &Path, name: &str) -> Result<tokio::net::TcpStream, String> {
        let bytes = wait_for(dir, name, PHASE_TIMEOUT).ok_or(format!("no {name} from parent"))?;
        let std_stream = socket_from_info(&bytes)?;
        std_stream.set_nonblocking(true).map_err(|e| format!("set_nonblocking: {e}"))?;
        tokio::net::TcpStream::from_std(std_stream).map_err(|e| format!("tokio from_std: {e}"))
    }

    pub fn child(port: &str, dir: &str) -> i32 {
        start();
        let dir = PathBuf::from(dir);
        let port: u16 = port.parse().expect("port");
        // SAFETY: WSADATA is a plain out-parameter.
        unsafe {
            let mut data: WSADATA = std::mem::zeroed();
            let rc = WSAStartup(0x0202, &mut data);
            log("child", &format!("WSAStartup rc={rc}"));
        }
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        rt.block_on(async move {
            // Phase 1: control.
            let control = match tokio::time::timeout(
                Duration::from_secs(5),
                tokio::net::TcpStream::connect(("127.0.0.1", port)),
            )
            .await
            {
                Ok(Ok(_)) => "OK child's own loopback connect SUCCEEDED (no isolation)".to_string(),
                Ok(Err(e)) => format!("ERR child's own connect refused/failed: {e}"),
                Err(_) => "ERR child's own connect timed out after 5s (network isolation)".to_string(),
            };
            log("child", &control);
            write_atomic(&dir, "control.txt", control.as_bytes());

            // Phase 2: handoff.
            let mut s1 = match adopt(&dir, "proto1.bin") {
                Ok(s) => Some(s),
                Err(e) => {
                    write_atomic(&dir, "r1.txt", format!("ERR {e}").as_bytes());
                    None
                }
            };
            if let Some(s) = s1.as_mut() {
                let r = round_trip(s, "hello1").await;
                log("child", &format!("r1 {r}"));
                write_atomic(&dir, "r1.txt", r.as_bytes());
            }

            // Phase 3: same socket after the allow rules.
            if wait_for(&dir, "go2", PHASE_TIMEOUT).is_some() {
                let r = match s1.as_mut() {
                    Some(s) => round_trip(s, "hello2").await,
                    None => "ERR no socket from phase 2".to_string(),
                };
                log("child", &format!("r2 {r}"));
                write_atomic(&dir, "r2.txt", r.as_bytes());
            }

            // Phase 4: fresh handoff after the policy change.
            let mut s3 = match adopt(&dir, "proto3.bin") {
                Ok(s) => Some(s),
                Err(e) => {
                    write_atomic(&dir, "r3.txt", format!("ERR {e}").as_bytes());
                    None
                }
            };
            if let Some(s) = s3.as_mut() {
                let r = round_trip(s, "hello3").await;
                log("child", &format!("r3 {r}"));
                write_atomic(&dir, "r3.txt", r.as_bytes());
            }

            // Phase 5: after block rules (informational).
            if wait_for(&dir, "go4", PHASE_TIMEOUT).is_some() {
                let a = match s1.as_mut() {
                    Some(s) => round_trip(s, "hello4a").await,
                    None => "ERR none".to_string(),
                };
                let b = match s3.as_mut() {
                    Some(s) => round_trip(s, "hello4b").await,
                    None => "ERR none".to_string(),
                };
                let r = if a.starts_with("OK") && b.starts_with("OK") {
                    format!("OK both sockets still pass ({a}; {b})")
                } else {
                    format!("ERR s1: {a}; s3: {b}")
                };
                log("child", &format!("r4 {r}"));
                write_atomic(&dir, "r4.txt", r.as_bytes());
            }

            let _ = wait_for(&dir, "done", PHASE_TIMEOUT);
        });
        0
    }
}
