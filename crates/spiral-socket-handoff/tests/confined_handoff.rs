//! The production property behind ADR 0039, per platform: a child
//! spawned by [`spawn_confined_child`] with the renderer preset
//! (network **denied**) cannot open its own loopback connection,
//! yet uses a loopback socket the parent connected and handed over.
//!
//! On Windows this is the AppContainer case that motivated M3-34:
//! the child's own connect is dropped by WFP's
//! `AppContainerLoopback` filter, while the parent-connected flow
//! stays permitted (spike evidence in
//! `docs/research/2026-12-renderer-socket-broker.md`). On macOS
//! the profile is the M3-25 `(deny default)` renderer profile; on
//! Linux, the Landlock + seccomp applicator.
//!
//! The parent re-runs this test binary confined with
//! `--exact confined_handoff_fixture_child`; the fixture arm is a
//! no-op in normal runs. Off a workspace build on Linux/Windows the
//! sandbox helper binary may be absent; `spawn_confined_child` then
//! fails closed and so does this test.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use spiral_sandbox::confinement::spawn::spawn_confined_child;
use spiral_sandbox::ConfinementProfile;
use spiral_socket_handoff::HandoffChannel;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const ENV_SCRATCH: &str = "SPIRAL_M3_34_HANDOFF_SCRATCH";
const ENV_ENDPOINT: &str = "SPIRAL_M3_34_HANDOFF_ENDPOINT";
const ENV_PORT: &str = "SPIRAL_M3_34_HANDOFF_PORT";
const CHILD_TEST: &str = "confined_handoff_fixture_child";

/// Fixture child arm (runs only in the confined copy).
#[test]
fn confined_handoff_fixture_child() {
    let args: Vec<String> = std::env::args().collect();
    let spawned = args.iter().any(|a| a == "--exact") && args.iter().any(|a| a == CHILD_TEST);
    let (Ok(scratch), true) = (std::env::var(ENV_SCRATCH), spawned) else {
        return;
    };
    let endpoint = std::env::var(ENV_ENDPOINT).expect("fixture endpoint");
    let port: u16 = std::env::var(ENV_PORT)
        .expect("fixture port")
        .parse()
        .expect("numeric port");
    let mut lines = Vec::new();

    // The sandbox must refuse the child's own loopback connection.
    match TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Duration::from_secs(3)) {
        Ok(_) => lines.push("DIRECT:OK".to_string()),
        Err(e) => lines.push(format!("DIRECT:ERR:{:?}", e.kind())),
    }

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let handoff = runtime.block_on(async {
        #[cfg(unix)]
        let mut channel = HandoffChannel::new(
            tokio::net::UnixStream::connect(&endpoint)
                .await
                .map_err(|e| format!("IPC:ERR:{:?}", e.kind()))?,
        );
        #[cfg(windows)]
        let mut channel = HandoffChannel::new(
            tokio::net::windows::named_pipe::ClientOptions::new()
                .open(&endpoint)
                .map_err(|e| format!("IPC:ERR:{:?}", e.kind()))?,
            None,
        );
        let received = channel
            .recv()
            .await
            .map_err(|e| format!("RECV:ERR:{e}"))?
            .ok_or("RECV:ERR:eof")?;
        let socket = received.socket.ok_or("RECV:ERR:no socket")?;
        socket
            .set_nonblocking(true)
            .map_err(|e| format!("ADOPT:ERR:{e}"))?;
        let mut stream =
            tokio::net::TcpStream::from_std(socket).map_err(|e| format!("ADOPT:ERR:{e}"))?;
        stream
            .write_all(b"ping")
            .await
            .map_err(|e| format!("WRITE:ERR:{:?}", e.kind()))?;
        let mut buf = [0u8; 64];
        let n = tokio::time::timeout(Duration::from_secs(10), stream.read(&mut buf))
            .await
            .map_err(|_| "READ:ERR:timeout".to_string())?
            .map_err(|e| format!("READ:ERR:{:?}", e.kind()))?;
        Ok::<String, String>(format!("HANDOFF:OK:{}", String::from_utf8_lossy(&buf[..n])))
    });
    lines.push(handoff.unwrap_or_else(|e| e));

    std::fs::write(PathBuf::from(scratch).join("report.txt"), lines.join("\n"))
        .expect("child writes its report inside the scratch root");
}

fn scratch_dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("spiral-m3-34-handoff-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch dir");
    // Canonical: Seatbelt matches real paths (/private/var on macOS).
    dir.canonicalize().expect("canonical scratch")
}

/// Loopback server: one `ping` → `echo:ping` per connection.
fn echo_server() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            let Ok(mut conn) = conn else { continue };
            std::thread::spawn(move || {
                let mut buf = [0u8; 64];
                if let Ok(n) = conn.read(&mut buf) {
                    let _ = conn.write_all(&[b"echo:", &buf[..n]].concat());
                }
            });
        }
    });
    port
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn confined_child_uses_a_parent_connected_loopback_socket() {
    let scratch = scratch_dir();
    let port = echo_server();
    let exe = std::env::current_exe().unwrap();
    let mut profile = ConfinementProfile::renderer(&scratch, &exe);

    #[cfg(unix)]
    let (endpoint, listener) = {
        let path = scratch.join("handoff.sock");
        let listener = tokio::net::UnixListener::bind(&path).expect("bind handoff socket");
        profile = profile.with_ipc_socket(&path);
        (path.to_string_lossy().into_owned(), listener)
    };
    #[cfg(windows)]
    let (endpoint, server) = {
        use std::os::windows::io::AsRawHandle;
        let name = format!(r"\\.\pipe\spiral-m3-34-handoff-{}", std::process::id());
        let server = tokio::net::windows::named_pipe::ServerOptions::new()
            .first_pipe_instance(true)
            .write_dac(true)
            .create(&name)
            .expect("create handoff pipe");
        profile = profile.with_ipc_pipe_handle(server.as_raw_handle() as usize as u64);
        (name, server)
    };

    std::env::set_var(ENV_SCRATCH, &scratch);
    std::env::set_var(ENV_ENDPOINT, &endpoint);
    std::env::set_var(ENV_PORT, port.to_string());
    let args = ["--exact", CHILD_TEST, "--nocapture", "--test-threads=1"];
    let mut confined = spawn_confined_child(&profile, &exe.to_string_lossy(), &args)
        .expect("spawn_confined_child launches the fixture child");

    let accept = async {
        #[cfg(unix)]
        {
            let (stream, _) = listener.accept().await?;
            Ok::<_, std::io::Error>(HandoffChannel::new(stream))
        }
        #[cfg(windows)]
        {
            server.connect().await?;
            // The verified pid from the launcher, never a claim.
            Ok::<_, std::io::Error>(HandoffChannel::new(server, Some(confined.pid)))
        }
    };
    let mut channel = tokio::time::timeout(Duration::from_secs(120), accept)
        .await
        .expect("confined child connects to the handoff endpoint within 120s")
        .expect("accept handoff connection");

    let conn = TcpStream::connect(("127.0.0.1", port)).expect("parent connects to loopback");
    channel
        .send(b"socket", Some(&conn))
        .await
        .expect("hand over");
    drop(conn);

    let deadline = Instant::now() + Duration::from_secs(60);
    let status = loop {
        if let Some(status) = confined.child.try_wait().expect("wait child") {
            break status;
        }
        assert!(
            Instant::now() < deadline,
            "confined child did not exit within 60s"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    let report = std::fs::read_to_string(scratch.join("report.txt")).unwrap_or_default();
    let _ = std::fs::remove_dir_all(&scratch);
    assert!(
        status.success(),
        "confined child failed ({status:?}):\n{report}"
    );
    assert!(
        report.lines().any(|l| l.starts_with("DIRECT:ERR")),
        "the sandbox let the child connect by itself:\n{report}"
    );
    assert!(
        report.lines().any(|l| l == "HANDOFF:OK:echo:ping"),
        "handed-over socket did not round-trip:\n{report}"
    );
}
