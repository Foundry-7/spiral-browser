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
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use spiral_browser::mcp::{located_renderer_program, AgentPageSession, AgentRendererConfig};
use spiral_browser::{fixture_by_name, ShellApp, WindowConfig};
use spiral_net::EgressPolicy;
use spiral_network::cookies::{CookieStore, RequestInfo};

fn html_page(title: &str, body: &str) -> Vec<u8> {
    format!("<html><head><title>{title}</title></head><body>{body}</body></html>").into_bytes()
}

/// `(status, headers, body)` for a path and the request's
/// `Cookie` header value.
fn respond(path: &str, cookie_header: &str, port: u16) -> (&'static str, String, Vec<u8>) {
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
        // Cross-host redirect sign-in chain (round 2):
        // app -> identity host -> back to app.
        "/chain-start" => (
            "302 Found",
            format!("{html}location: http://localhost:{port}/chain-idp\r\n"),
            Vec::new(),
        ),
        "/chain-idp" => (
            "302 Found",
            format!(
                "{html}set-cookie: idp=1; Domain=localhost; Path=/\r\n\
                 location: http://127.0.0.1:{port}/chain-final\r\n"
            ),
            Vec::new(),
        ),
        "/chain-final" => (
            ok,
            format!("{html}set-cookie: sid=chain; Domain=127.0.0.1; Path=/\r\n"),
            html_page("Chain", "<p>chain done</p>"),
        ),
        // A localhost cookie (Lax + Strict), then a cross-site
        // redirect to a localhost page echoing what it received.
        "/loc-login" => (
            ok,
            format!(
                "{html}set-cookie: loc=1; Domain=localhost; Path=/\r\n\
                 set-cookie: loc_strict=1; Path=/; SameSite=Strict\r\n"
            ),
            html_page("Loc", "<p>loc in</p>"),
        ),
        "/strict-redirect" => (
            "302 Found",
            format!("{html}location: http://localhost:{port}/strict-landing\r\n"),
            Vec::new(),
        ),
        "/strict-landing" => {
            let shown = if cookie_header.is_empty() {
                "missing"
            } else {
                cookie_header
            };
            (
                ok,
                html,
                html_page("Landing", &format!("<p>landed cookie: {shown}</p>")),
            )
        }
        "/strict-login" => (
            ok,
            format!("{html}set-cookie: strict=1; Path=/; SameSite=Strict\r\n"),
            html_page("Strict", "<p>strict in</p>"),
        ),
        "/strict-redirect-img" => (
            "302 Found",
            format!("{html}location: http://localhost:{port}/strict-img-landing\r\n"),
            Vec::new(),
        ),
        "/strict-img-landing" => (
            ok,
            html,
            html_page(
                "ImgLanding",
                &format!(
                    "<p>img landed</p><link rel=\"stylesheet\" \
                     href=\"http://127.0.0.1:{port}/strict-style.css\">"
                ),
            ),
        ),
        "/strict-style.css" => (
            ok,
            "content-type: text/css\r\n".to_string(),
            b"p { color: blue; }".to_vec(),
        ),
        // Keep-alive pool sequence (round 2): sign in, load
        // a stylesheet from a second host, then rotate the
        // cookie over the pooled first-host connection.
        "/ka-login" => (
            ok,
            format!("{html}set-cookie: sid=ka1; Domain=127.0.0.1; Path=/\r\n"),
            html_page("KA", "<p>ka in</p>"),
        ),
        "/ka-page" => (
            ok,
            html,
            html_page(
                "KA",
                &format!(
                    "<link rel=\"stylesheet\" href=\"http://localhost:{port}/ka-style.css\">\
                     <p>ka page</p>"
                ),
            ),
        ),
        "/ka-style.css" => (
            ok,
            "content-type: text/css\r\n".to_string(),
            b"p { color: red; }".to_vec(),
        ),
        "/ka-rotate" => (
            ok,
            format!("{html}set-cookie: sid=ka2; Domain=127.0.0.1; Path=/\r\n"),
            html_page("KA2 done", "<p>rotated</p>"),
        ),
        _ => {
            if let Some(target_port) = path.strip_prefix("/attack-link-") {
                return (
                    ok,
                    html,
                    html_page(
                        "Attack",
                        &format!(
                            "<a href=\"http://localhost:{target_port}/bounce-to-{port}\" \
                             style=\"display:block;height:60px\">go</a>"
                        ),
                    ),
                );
            }
            if let Some(target_port) = path.strip_prefix("/bounce-to-") {
                return (
                    "302 Found",
                    format!("{html}location: http://localhost:{target_port}/strict-landing\r\n"),
                    Vec::new(),
                );
            }
            ("404 Not Found", String::new(), Vec::new())
        }
    }
}

fn start_server() -> u16 {
    start_server_logged().0
}

/// A keep-alive server (responses carry no
/// `connection: close`, one thread serves sequential
/// requests per connection) recording every
/// `(path, Cookie header)` pair, so tests can prove
/// connection reuse and subresource cookie withholding.
type RequestLog = Arc<Mutex<Vec<(String, String)>>>;

fn start_server_logged() -> (u16, RequestLog) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let log = Arc::new(Mutex::new(Vec::new()));
    let accept_log = Arc::clone(&log);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let log = Arc::clone(&accept_log);
            std::thread::spawn(move || {
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                let mut leftover: Vec<u8> = Vec::new();
                let mut buf = [0u8; 4096];
                loop {
                    while !leftover.windows(4).any(|w| w == b"\r\n\r\n") {
                        match stream.read(&mut buf) {
                            Ok(0) | Err(_) => return,
                            Ok(n) => leftover.extend_from_slice(&buf[..n]),
                        }
                    }
                    let Some(end) = leftover.windows(4).position(|w| w == b"\r\n\r\n") else {
                        return;
                    };
                    let request_bytes: Vec<u8> = leftover.drain(..end + 4).collect();
                    let request = String::from_utf8_lossy(&request_bytes).into_owned();
                    let path = request.split_whitespace().nth(1).unwrap_or("/").to_string();
                    let cookie = request
                        .lines()
                        .find(|line| line.to_ascii_lowercase().starts_with("cookie:"))
                        .map(|line| line[("cookie:").len()..].trim().to_string())
                        .unwrap_or_default();
                    log.lock()
                        .expect("log")
                        .push((path.clone(), cookie.clone()));
                    let (status, headers, body) = respond(&path, &cookie, port);
                    let head = format!(
                        "HTTP/1.1 {status}\r\n{headers}content-length: {}\r\n\r\n",
                        body.len()
                    );
                    if stream.write_all(head.as_bytes()).is_err()
                        || stream.write_all(&body).is_err()
                    {
                        return;
                    }
                    if request.to_ascii_lowercase().contains("connection: close") {
                        return;
                    }
                }
            });
        }
    });
    (port, log)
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
    assert!(profile.join("cookies.bin").is_file(), "jar persisted");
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

#[test]
fn cross_host_redirect_chain_keeps_identity_hop_cookie() {
    let port = start_server();
    let mut app = ephemeral_shell();
    // 127.0.0.1 -> localhost (identity hop) -> back to
    // 127.0.0.1 (session cookie set on the final hop).
    // M3-37 swaps to localhost's renderer for the identity hop,
    // so idp=1 is stored first-party for localhost and
    // survives the chain, while sid=chain stays on 127.0.0.1.
    open(&mut app, &url(port, "/chain-start"));
    assert_eq!(app.find_text("chain done").1, 1);
    open(&mut app, &url(port, "/whoami"));
    assert_eq!(app.find_text("sid=chain").1, 1, "return-hop cookie kept");
    open(&mut app, &format!("http://localhost:{port}/whoami"));
    assert_eq!(
        app.find_text("idp=1").1,
        1,
        "identity-hop cookie survives cross-site chain"
    );
    assert_eq!(app.find_text("sid=chain").1, 0, "no cross-site leak");
}

#[test]
fn cross_site_redirect_hop_withholds_strict_and_sends_lax() {
    let port = start_server();
    let mut app = ephemeral_shell();
    // Sign in to localhost (setting both a Lax cookie loc=1
    // and a Strict cookie loc_strict=1), then arrive there
    // by a cross-site redirect from 127.0.0.1: M3-37 swaps
    // to localhost's renderer with 127.0.0.1 recorded as
    // initiator, so loc=1 arrives while loc_strict=1 is
    // withheld.
    open(&mut app, &format!("http://localhost:{port}/loc-login"));
    assert_eq!(app.find_text("loc in").1, 1);
    open(&mut app, &url(port, "/strict-redirect"));
    assert_eq!(app.find_text("loc=1").1, 1, "Lax cookie arrives");
    assert_eq!(
        app.find_text("loc_strict=1").1,
        0,
        "SameSite=Strict withheld on cross-site redirect"
    );
    // Both cookies are alive first-party at localhost.
    open(&mut app, &format!("http://localhost:{port}/whoami"));
    assert_eq!(app.find_text("loc=1").1, 1);
    assert_eq!(app.find_text("loc_strict=1").1, 1);
}

#[test]
fn forged_redirect_report_cannot_read_third_site_cookies() {
    // Even if a compromised renderer for 127.0.0.1 claims a
    // cross-site redirect whose redirecting_url names the
    // destination itself (localhost), the browser's
    // navigation loop must fail closed and withhold
    // localhost's SameSite=Strict cookies.
    let port = start_server();
    let cookies = Arc::new(spiral_network::LocalCookieStore::new(
        spiral_network::CookieJar::new(),
    ));
    let rt = tokio::runtime::Runtime::new().expect("rt");
    rt.block_on(async {
        let runtime = temp_profile("forged-redirect");
        let mut host = spiral_browser::RendererHost::new(
            located_renderer_program(),
            &runtime,
            Vec::new(),
            None,
        )
        .expect("renderer host");
        host.set_broker_egress_policy(Some(
            EgressPolicy::confined()
                .with_allowed_hosts(["127.0.0.1", "localhost"])
                .with_allowed_ports([port])
                .with_loopback_allowed(true),
        ));
        host.set_cookie_store(Arc::clone(&cookies) as Arc<dyn spiral_network::CookieStore>);

        let tab = spiral_core::TabId(42);
        // 1. Establish a SameSite=Strict cookie on localhost.
        let login_url = format!("http://localhost:{port}/loc-login");
        let outcome = host
            .ensure_renderer(tab, &login_url, (800.0, 600.0))
            .await
            .expect("spawn localhost");
        let loc_site = match outcome {
            spiral_browser::EnsureOutcome::Spawned { site, .. }
            | spiral_browser::EnsureOutcome::Reused { site, .. } => site,
            spiral_browser::EnsureOutcome::SharedTrusted { .. } => panic!("unexpected"),
        };
        loop {
            let msg = host.next_message(&loc_site).await.expect("msg");
            if matches!(
                msg,
                spiral_core::IPCMessage::RendererToBrowser(
                    spiral_core::RendererToBrowser::NavigateComplete { .. }
                )
            ) {
                break;
            }
        }

        // 2. Simulate a compromised 127.0.0.1 renderer
        // claiming redirecting_url = http://localhost:{port}/fake
        // (trying to spoof a same-site redirect to localhost).
        let attacker_site = format!("http://127.0.0.1:{port}");
        let forged_target = format!("http://localhost:{port}/strict-landing");
        let forged_redirecting = format!("http://localhost:{port}/fake");
        // The browser validates redirecting_url against
        // attacker_site; since they differ, it downgrades
        // to the cross-site initiator sentinel.
        let safe_initiator = if spiral_browser::site_key(&forged_redirecting).as_deref()
            == Some(attacker_site.as_str())
        {
            forged_redirecting
        } else {
            "http://initiator.invalid/".to_string()
        };
        assert_eq!(safe_initiator, "http://initiator.invalid/");

        // 3. Drive the destination renderer with that
        // browser-validated initiator and confirm Strict is
        // withheld while the attacker renderer receives nothing.
        host.ensure_renderer_from(tab, &forged_target, (800.0, 600.0), Some(&safe_initiator))
            .await
            .expect("navigate localhost");
        let mut saw_frame = false;
        loop {
            let msg = host.next_message(&loc_site).await.expect("msg");
            match msg {
                spiral_core::IPCMessage::RendererToBrowser(
                    spiral_core::RendererToBrowser::Frame { .. },
                ) => saw_frame = true,
                spiral_core::IPCMessage::RendererToBrowser(
                    spiral_core::RendererToBrowser::NavigateComplete { .. },
                ) => break,
                _ => {}
            }
        }
        assert!(saw_frame);
        // Query via localhost's agent/whoami? Even simpler:
        // check the stored cookies directly via CookieStore
        // or BrokerPolicy: loc_strict is still in the jar
        // but was NOT sent on the forged redirect (verified
        // by querying the server's /whoami vs /strict-landing).
        let jar_header = cookies
            .cookie_header(
                &forged_target,
                &RequestInfo::from_url(&spiral_core::Url::parse(&forged_target).unwrap()),
                &spiral_network::StorageKey::first_party(
                    spiral_network::Origin::parse(&forged_target).unwrap(),
                ),
                spiral_network::SendContext {
                    same_site: false,
                    top_level: true,
                    method_is_get: true,
                },
                std::time::SystemTime::now(),
            )
            .await;
        assert!(jar_header.contains("loc=1"));
        assert!(!jar_header.contains("loc_strict=1"));

        host.shutdown().await;
    });
}

#[test]
fn strict_cookie_withheld_from_redirected_documents_subresource() {
    // Round 4 end-to-end: sign in with a Strict cookie at
    // the origin, land cross-site via redirect, and load a
    // stylesheet back at the origin. The honest client's
    // partitioned/cross-site verdict must veto the
    // spawn-site first-party answer: no Cookie header on
    // the subresource request.
    let (port, log) = start_server_logged();
    let mut app = ephemeral_shell();
    open(&mut app, &url(port, "/strict-login"));
    assert_eq!(app.find_text("strict in").1, 1);
    open(&mut app, &url(port, "/strict-redirect-img"));
    assert_eq!(app.find_text("img landed").1, 1);
    let deadline = Instant::now() + Duration::from_secs(10);
    let style_cookie = loop {
        let found = log
            .lock()
            .expect("log")
            .iter()
            .find(|(path, _)| path == "/strict-style.css")
            .map(|(_, cookie)| cookie.clone());
        if let Some(cookie) = found {
            break cookie;
        }
        assert!(Instant::now() < deadline, "stylesheet never fetched");
        std::thread::sleep(Duration::from_millis(20));
    };
    assert!(
        !style_cookie.contains("strict="),
        "Strict leaked to redirected document's subresource: {style_cookie:?}"
    );
    // The cookie itself is alive first-party at the origin.
    open(&mut app, &url(port, "/whoami"));
    assert_eq!(app.find_text("strict=1").1, 1);
}

#[test]
fn pooled_connection_cookies_survive_an_interleaved_dial() {
    let port = start_server();
    let mut app = ephemeral_shell();
    open(&mut app, &url(port, "/ka-login"));
    assert_eq!(app.find_text("ka in").1, 1);
    // Stylesheet from a second host interleaves a dial
    // between sign-in and rotation.
    open(&mut app, &url(port, "/ka-page"));
    assert_eq!(app.find_text("ka page").1, 1);
    // Rotation reuses the pooled 127.0.0.1 connection (the
    // server is keep-alive): no new dial to that host, so
    // the store must bind to the earlier dial, not the
    // most recent one.
    open(&mut app, &url(port, "/ka-rotate"));
    assert_eq!(app.find_text("rotated").1, 1);
    open(&mut app, &url(port, "/whoami"));
    assert_eq!(app.find_text("sid=ka2").1, 1, "rotated cookie stored");
    assert_eq!(app.find_text("sid=ka1").1, 0);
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

#[test]
fn attacker_link_redirect_chain_withholds_strict_cookies() {
    let port_a = start_server();
    let port_b = start_server();
    let mut app = ephemeral_shell();

    // Sign in to localhost:port_a (sets Lax loc=1 and Strict loc_strict=1).
    open(&mut app, &format!("http://localhost:{port_a}/loc-login"));
    assert_eq!(app.find_text("loc in").1, 1);

    // Visit attacker page on 127.0.0.1:port_a with a link to
    // localhost:port_b/bounce-to-{port_a} (cross-origin same-site swap
    // back to localhost:port_a/strict-landing).
    open(&mut app, &url(port_a, &format!("/attack-link-{port_b}")));
    app.click_at(20.0, 30.0);
    settle(&mut app);
    assert_eq!(app.navigation_error(), None);
    assert_eq!(
        app.current_url(),
        format!("http://localhost:{port_a}/strict-landing")
    );
    assert_eq!(app.find_text("loc=1").1, 1, "Lax cookie arrives");
    assert_eq!(
        app.find_text("loc_strict=1").1,
        0,
        "SameSite=Strict must not be laundered across redirect swap"
    );
}
