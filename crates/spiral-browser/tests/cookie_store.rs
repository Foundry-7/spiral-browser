//! Integration test: cookies live in the browser process
//! and survive restarts (M3-56, ADR 0046).
//!
//! Drives the shell (and one agent session) through real
//! renderer processes against loopback servers. The same
//! cookie jar must serve every renderer of the site
//! (across ports), persist on disk for persistent
//! profiles, never leak to another site's renderer, never
//! be script-readable when `HttpOnly`, ride along on
//! downloads, and stay separate for agent sessions.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use spiral_browser::mcp::{located_renderer_program, AgentPageSession, AgentRendererConfig};
use spiral_browser::{fixture_by_name, ShellApp, WindowConfig};
use spiral_net::EgressPolicy;

fn html_page(title: &str, body: &str) -> Vec<u8> {
    format!("<html><head><title>{title}</title></head><body>{body}</body></html>").into_bytes()
}

/// `(status, headers, body)` for a path and the request's
/// `Cookie` header value.
fn respond(path: &str, cookie_header: &str) -> (&'static str, String, Vec<u8>) {
    let ok = "200 OK";
    let html = "content-type: text/html\r\n".to_string();
    match path {
        "/login" => (
            ok,
            format!(
                "{html}set-cookie: sid=abc123; Domain=127.0.0.1; Path=/\r\n\
                 set-cookie: session=xyz; Path=/; HttpOnly\r\n"
            ),
            html_page("Login", "<p>Logged in</p>"),
        ),
        "/whoami" => {
            let shown = if cookie_header.is_empty() {
                "missing"
            } else {
                cookie_header
            };
            (
                ok,
                html,
                html_page("Who", &format!("<p>cookie: {shown}</p>")),
            )
        }
        "/script-cookie" => (
            ok,
            html,
            html_page(
                "Probe",
                "<p>probe</p><script>try { document.title = document.cookie; } \
                 catch (e) { document.title = 'no-cookie-api'; }</script>",
            ),
        ),
        "/protected-file" => {
            if cookie_header.contains("sid=abc123") {
                (
                    ok,
                    "content-type: application/octet-stream\r\n\
                     content-disposition: attachment; filename=\"report.bin\"\r\n"
                        .to_string(),
                    b"file-bytes".to_vec(),
                )
            } else {
                (
                    "401 Unauthorized",
                    "content-type: text/plain\r\n".to_string(),
                    b"no".to_vec(),
                )
            }
        }
        _ => ("404 Not Found", String::new(), Vec::new()),
    }
}

fn start_server() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
            let mut received = Vec::new();
            let mut buf = [0u8; 4096];
            while !received.windows(4).any(|w| w == b"\r\n\r\n") {
                match stream.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => received.extend_from_slice(&buf[..n]),
                }
            }
            let request = String::from_utf8_lossy(&received).into_owned();
            let path = request.split_whitespace().nth(1).unwrap_or("/").to_string();
            let cookie = request
                .lines()
                .find(|line| line.to_ascii_lowercase().starts_with("cookie:"))
                .map(|line| line[("cookie:").len()..].trim().to_string())
                .unwrap_or_default();
            let (status, headers, body) = respond(&path, &cookie);
            let head = format!(
                "HTTP/1.1 {status}\r\n{headers}content-length: {}\r\nconnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(&body);
        }
    });
    port
}

fn url(port: u16, path: &str) -> String {
    format!("http://127.0.0.1:{port}{path}")
}

fn shell(config: WindowConfig) -> ShellApp {
    ShellApp::new(config, fixture_by_name("alpha").expect("alpha fixture")).expect("shell app")
}

fn ephemeral_shell() -> ShellApp {
    shell(WindowConfig {
        ephemeral: true,
        ..WindowConfig::default()
    })
}

fn settle(app: &mut ShellApp) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while app.navigation_in_flight() {
        let _ = app.poll_renderer();
        assert!(Instant::now() < deadline, "navigation did not settle");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn open(app: &mut ShellApp, url: &str) {
    app.navigate_to(url).expect("navigate");
    settle(app);
    assert_eq!(app.navigation_error(), None, "{url}");
}

fn temp_profile(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("spiral-cookies-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("profile dir");
    dir
}

#[test]
fn sign_in_survives_ports_restarts_and_not_ephemeral() {
    let port_a = start_server();
    let port_b = start_server();
    let profile = temp_profile("persist");
    let persistent = || {
        shell(WindowConfig {
            ephemeral: false,
            history_dir: Some(profile.clone()),
            ..WindowConfig::default()
        })
    };

    let mut app = persistent();
    open(&mut app, &url(port_a, "/login"));
    assert_eq!(app.find_text("Logged in").1, 1);
    // A different port is a different origin and a
    // different renderer process, but the same site:
    // the browser-owned jar sends the cookie there.
    open(&mut app, &url(port_b, "/whoami"));
    assert_eq!(app.find_text("sid=abc123").1, 1, "cookie crosses ports");
    assert!(profile.join("cookies.postcard").is_file(), "jar persisted");
    drop(app);

    // After a restart the persistent profile still has it.
    let mut app = persistent();
    open(&mut app, &url(port_b, "/whoami"));
    assert_eq!(app.find_text("sid=abc123").1, 1, "cookie survives restart");
    drop(app);

    // An ephemeral profile never writes it down.
    let mut app = ephemeral_shell();
    open(&mut app, &url(port_b, "/whoami"));
    assert_eq!(app.find_text("sid=abc123").1, 0, "ephemeral starts empty");
    assert_eq!(app.find_text("missing").1, 1);
}

#[test]
fn another_sites_renderer_cannot_get_the_cookie() {
    let port = start_server();
    let mut app = ephemeral_shell();

    open(&mut app, &url(port, "/login"));
    assert_eq!(app.find_text("Logged in").1, 1);
    // Same server, different host name = different site:
    // the 127.0.0.1 cookies must not be sent (or readable)
    // there.
    open(&mut app, &format!("http://localhost:{port}/whoami"));
    assert_eq!(app.find_text("sid=abc123").1, 0, "cross-site leak");
    assert_eq!(app.find_text("missing").1, 1);

    // HttpOnly rides the wire (whoami on the 127.0.0.1
    // origin shows it) but page script cannot read it back.
    open(&mut app, &url(port, "/whoami"));
    assert_eq!(app.find_text("session=xyz").1, 1, "HttpOnly sent on wire");
    open(&mut app, &url(port, "/script-cookie"));
    let title = app.document_title().unwrap_or_default();
    assert!(
        !title.contains("session=") && !title.contains("xyz"),
        "script must not read the HttpOnly cookie, title={title:?}"
    );
}

#[test]
fn downloads_send_the_pages_cookies() {
    let port = start_server();
    let downloads = temp_profile("downloads");
    let mut app = shell(WindowConfig {
        ephemeral: true,
        downloads_dir: Some(downloads.clone()),
        ..WindowConfig::default()
    });

    // Without the sign-in cookie the file is refused (401
    // body shown as a page, and saving it fails).
    open(&mut app, &url(port, "/protected-file"));
    assert_eq!(app.find_text("no").1, 1, "401 body shown");
    assert!(app.download_current().is_err(), "401 cannot be saved");

    open(&mut app, &url(port, "/login"));
    // The file offer itself reports as a download-kind load
    // outcome, so this navigation skips open()'s
    // no-navigation-error assertion.
    app.navigate_to(&url(port, "/protected-file"))
        .expect("navigate");
    settle(&mut app);
    let record = app.download_current().expect("download saves");
    assert_eq!(
        std::fs::read(&record.dest).expect("saved file"),
        b"file-bytes",
        "the cookie-bearing download landed"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn agent_sessions_have_their_own_store() {
    let port = start_server();
    let mut session = AgentPageSession::with_config(AgentRendererConfig {
        program: located_renderer_program(),
        runtime_dir: std::env::temp_dir()
            .join(format!("spiral-agent-cookies-{}", std::process::id())),
        profile_dir: None,
        broker_egress: Some(
            EgressPolicy::confined()
                .with_allowed_hosts(["127.0.0.1"])
                .with_allowed_ports([port])
                .with_loopback_allowed(true),
        ),
        cookie_store: None,
    })
    .expect("agent session");

    session
        .navigate(&url(port, "/login"))
        .await
        .expect("agent login");
    session
        .navigate(&url(port, "/whoami"))
        .await
        .expect("agent whoami");
    let snapshot = session.snapshot(None).await.expect("snapshot");
    assert!(
        snapshot.contains("sid=abc123"),
        "agent jar has it: {snapshot}"
    );
    drop(session);

    // The user's store never saw the agent's sign-in. (On a
    // blocking thread: dropping a ShellApp — which owns a
    // runtime — inside an async context panics.)
    fn user_cannot_see_it(port: u16) -> bool {
        let mut app = ephemeral_shell();
        open(&mut app, &url(port, "/whoami"));
        app.find_text("sid=abc123").1 == 0 && app.find_text("missing").1 == 1
    }
    let isolated = tokio::task::spawn_blocking(move || user_cannot_see_it(port))
        .await
        .expect("blocking join");
    assert!(isolated, "agent cookie leaked to user");
}
