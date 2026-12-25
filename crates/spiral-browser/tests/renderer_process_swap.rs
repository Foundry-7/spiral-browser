//! Integration test: cross-origin redirects swap to the
//! destination site's renderer process (M3-37).
//!
//! Proves:
//! 1. A cross-origin redirect stops in the origin renderer (which
//!    never receives the destination's response body) and commits
//!    in the destination site's renderer.
//! 2. The destination renderer keeps its own Local Network Access
//!    permissions (no foreign-dial taint).
//! 3. An `http` -> `https` upgrade on one host swaps to the `https`
//!    site's renderer rather than following in-client.
//! 4. Same-origin redirects stay in-client, and cumulative redirect
//!    limits apply across renderer moves.

#![cfg(any(unix, windows))]

use std::io::{Read, Write};
use std::net::{IpAddr, TcpListener};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use spiral_browser::local_network::{
    Access, Initiator, LocalNetworkAccess, NetworkPermission, PromptAnswer,
};
use spiral_browser::mcp::{located_renderer_program, AgentPageSession, AgentRendererConfig};
use spiral_browser::{fixture_by_name, EnsureOutcome, RendererHost, ShellApp, WindowConfig};
use spiral_core::{IPCMessage, RendererToBrowser, TabId};
use spiral_net::EgressPolicy;

fn html_page(title: &str, body: &str) -> Vec<u8> {
    format!("<html><head><title>{title}</title></head><body>{body}</body></html>").into_bytes()
}

fn start_redirect_server() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            std::thread::spawn(move || {
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).unwrap_or(0);
                if n == 0 {
                    return;
                }
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req.split_whitespace().nth(1).unwrap_or("/");
                let (status, headers, body) = match path {
                    "/start" => (
                        "302 Found",
                        format!("content-type: text/html\r\nlocation: http://localhost:{port}/dest\r\n"),
                        Vec::new(),
                    ),
                    "/dest" => (
                        "200 OK",
                        "content-type: text/html\r\n".to_string(),
                        html_page("Dest", "<p>secret-dest-body</p>"),
                    ),
                    "/same-1" => (
                        "302 Found",
                        format!("content-type: text/html\r\nlocation: http://127.0.0.1:{port}/same-2\r\n"),
                        Vec::new(),
                    ),
                    "/same-2" => (
                        "200 OK",
                        "content-type: text/html\r\n".to_string(),
                        html_page("Same", "<p>same-origin-ok</p>"),
                    ),
                    "/upgrade" => (
                        "301 Moved Permanently",
                        format!("content-type: text/html\r\nlocation: https://127.0.0.1:{port}/secure\r\n"),
                        Vec::new(),
                    ),
                    "/bounce-a" => (
                        "302 Found",
                        format!("content-type: text/html\r\nlocation: http://localhost:{port}/bounce-b\r\n"),
                        Vec::new(),
                    ),
                    "/bounce-b" => (
                        "302 Found",
                        format!("content-type: text/html\r\nlocation: http://127.0.0.1:{port}/bounce-a\r\n"),
                        Vec::new(),
                    ),
                    "/script-redirect-page" => (
                        "200 OK",
                        "content-type: text/html\r\n".to_string(),
                        b"<html><head><title>ScriptRedir</title></head><body>\
                          <p id=\"out\">before</p>\
                          <script src=\"/script-redir.js\"></script>\
                          </body></html>"
                            .to_vec(),
                    ),
                    "/script-redir.js" => (
                        "302 Found",
                        format!(
                            "content-type: application/javascript\r\nlocation: http://127.0.0.1:{port}/script-target.js\r\n"
                        ),
                        Vec::new(),
                    ),
                    "/script-target.js" => (
                        "200 OK",
                        "content-type: application/javascript\r\n".to_string(),
                        b"document.getElementById('out').textContent = 'script-redirected-ok';"
                            .to_vec(),
                    ),
                    "/mixed-0" => (
                        "302 Found",
                        "content-type: text/html\r\nlocation: /mixed-1\r\n".to_string(),
                        Vec::new(),
                    ),
                    "/mixed-1" => (
                        "302 Found",
                        "content-type: text/html\r\nlocation: /mixed-2\r\n".to_string(),
                        Vec::new(),
                    ),
                    "/mixed-2" => (
                        "302 Found",
                        "content-type: text/html\r\nlocation: /mixed-3\r\n".to_string(),
                        Vec::new(),
                    ),
                    "/mixed-3" => (
                        "302 Found",
                        format!(
                            "content-type: text/html\r\nlocation: http://localhost:{port}/mixed-4\r\n"
                        ),
                        Vec::new(),
                    ),
                    "/mixed-4" => (
                        "302 Found",
                        "content-type: text/html\r\nlocation: /mixed-5\r\n".to_string(),
                        Vec::new(),
                    ),
                    "/mixed-5" => (
                        "302 Found",
                        "content-type: text/html\r\nlocation: /mixed-6\r\n".to_string(),
                        Vec::new(),
                    ),
                    "/mixed-6" => (
                        "200 OK",
                        "content-type: text/html\r\n".to_string(),
                        b"<html><body><p>should-not-reach</p></body></html>".to_vec(),
                    ),
                    "/mixed-5-ok-1" => (
                        "302 Found",
                        "content-type: text/html\r\nlocation: /mixed-5-ok-2\r\n".to_string(),
                        Vec::new(),
                    ),
                    "/mixed-5-ok-2" => (
                        "302 Found",
                        format!(
                            "content-type: text/html\r\nlocation: http://localhost:{port}/mixed-5-ok-3\r\n"
                        ),
                        Vec::new(),
                    ),
                    "/mixed-5-ok-3" => (
                        "302 Found",
                        "content-type: text/html\r\nlocation: /mixed-5-ok-4\r\n".to_string(),
                        Vec::new(),
                    ),
                    "/mixed-5-ok-4" => (
                        "302 Found",
                        "content-type: text/html\r\nlocation: /mixed-5-ok-5\r\n".to_string(),
                        Vec::new(),
                    ),
                    "/mixed-5-ok-5" => (
                        "200 OK",
                        "content-type: text/html\r\n".to_string(),
                        b"<html><body><p>mixed-5-ok</p></body></html>".to_vec(),
                    ),
                    _ => ("404 Not Found", "content-type: text/html\r\n".to_string(), Vec::new()),
                };
                let head = format!(
                    "HTTP/1.1 {status}\r\n{headers}content-length: {}\r\nconnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(&body);
            });
        }
    });
    port
}

fn ephemeral_shell() -> ShellApp {
    ShellApp::new(
        WindowConfig {
            ephemeral: true,
            ..WindowConfig::default()
        },
        fixture_by_name("alpha").expect("alpha fixture"),
    )
    .expect("shell app")
}

fn settle(app: &mut ShellApp) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while app.navigation_in_flight() {
        let _ = app.poll_renderer();
        assert!(Instant::now() < deadline, "navigation did not settle");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn temp_runtime(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("spiral-swap-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("runtime dir");
    dir
}

#[test]
fn cross_origin_redirect_commits_in_destination_renderer_and_isolates_first() {
    let port = start_redirect_server();
    let rt = tokio::runtime::Runtime::new().expect("rt");
    rt.block_on(async {
        let mut host = RendererHost::new(
            located_renderer_program(),
            temp_runtime("cross-origin"),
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

        let tab = TabId(1);
        let start_url = format!("http://127.0.0.1:{port}/start");
        let dest_url = format!("http://localhost:{port}/dest");
        let site_a = match host
            .ensure_renderer(tab, &start_url, (800.0, 600.0))
            .await
            .expect("spawn origin renderer")
        {
            EnsureOutcome::Spawned { site, .. } | EnsureOutcome::Reused { site, .. } => site,
            EnsureOutcome::SharedTrusted { .. } => panic!("unexpected shared-trusted"),
        };
        let pids_before = host.renderer_pids();
        assert_eq!(pids_before.len(), 1);

        // Origin renderer must stop at the 302 and emit
        // NavigationRedirect — never Frame or NavigateComplete
        // for the destination document.
        let (redirect_target, redirecting_url) = loop {
            match host.next_message(&site_a).await.expect("ipc") {
                IPCMessage::RendererToBrowser(RendererToBrowser::NavigationRedirect {
                    tab_id,
                    url,
                    redirecting_url,
                    hops: _,
                }) => {
                    assert_eq!(tab_id, tab);
                    break (url, redirecting_url);
                }
                IPCMessage::RendererToBrowser(RendererToBrowser::Frame { .. }) => {
                    panic!("origin renderer must never render destination body");
                }
                IPCMessage::RendererToBrowser(RendererToBrowser::NavigateComplete { .. }) => {
                    panic!("origin renderer must not complete cross-origin redirect");
                }
                _ => continue,
            }
        };
        assert_eq!(redirect_target, dest_url);
        assert_eq!(redirecting_url, start_url);

        // Browser ensures the destination site's renderer and
        // navigates it with the redirecting URL as initiator.
        let site_b = match host
            .ensure_renderer_from(
                tab,
                &redirect_target,
                (800.0, 600.0),
                Some(&redirecting_url),
            )
            .await
            .expect("spawn destination renderer")
        {
            EnsureOutcome::Spawned { site, .. } | EnsureOutcome::Reused { site, .. } => site,
            EnsureOutcome::SharedTrusted { .. } => panic!("unexpected shared-trusted"),
        };
        assert_ne!(site_a, site_b);
        assert_eq!(host.site_for_tab(tab), Some(site_b.as_str()));
        let pids_after = host.renderer_pids();
        assert_eq!(pids_after.len(), 2);

        let mut committed_url = None;
        let mut committed_title = None;
        loop {
            match host.next_message(&site_b).await.expect("ipc") {
                IPCMessage::RendererToBrowser(RendererToBrowser::Frame { url, title, .. }) => {
                    committed_url = Some(url);
                    committed_title = Some(title);
                }
                IPCMessage::RendererToBrowser(RendererToBrowser::NavigateComplete { .. }) => break,
                _ => continue,
            }
        }
        assert_eq!(committed_url.as_deref(), Some(dest_url.as_str()));
        assert_eq!(committed_title.as_deref(), Some("Dest"));

        host.shutdown().await;
    });

    // End-to-end through ShellApp (window.rs).
    let mut app = ephemeral_shell();
    app.navigate_to(&format!("http://127.0.0.1:{port}/start"))
        .expect("navigate");
    settle(&mut app);
    assert_eq!(app.navigation_error(), None);
    assert_eq!(app.find_text("secret-dest-body").1, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn agent_session_swaps_renderer_on_cross_origin_redirect() {
    let port = start_redirect_server();
    let mut session = AgentPageSession::with_config(AgentRendererConfig {
        program: located_renderer_program(),
        runtime_dir: std::env::temp_dir().join(format!("spiral-swap-agent-{}", std::process::id())),
        profile_dir: None,
        broker_egress: Some(
            EgressPolicy::confined()
                .with_allowed_hosts(["127.0.0.1", "localhost"])
                .with_allowed_ports([port])
                .with_loopback_allowed(true),
        ),
        cookie_store: None,
    })
    .expect("agent session");

    session
        .navigate(&format!("http://127.0.0.1:{port}/start"))
        .await
        .expect("agent redirect swap");
    let snapshot = session.snapshot(None).await.expect("snapshot");
    assert!(
        snapshot.contains("secret-dest-body"),
        "destination body missing in agent snapshot: {snapshot}"
    );
}

#[test]
fn http_to_https_upgrade_swaps_to_https_renderer() {
    let port = start_redirect_server();
    let rt = tokio::runtime::Runtime::new().expect("rt");
    rt.block_on(async {
        let mut host = RendererHost::new(
            located_renderer_program(),
            temp_runtime("http-to-https"),
            Vec::new(),
            None,
        )
        .expect("renderer host");
        host.set_broker_egress_policy(Some(
            EgressPolicy::confined()
                .with_allowed_hosts(["127.0.0.1"])
                .with_allowed_ports([port])
                .with_loopback_allowed(true),
        ));

        let tab = TabId(2);
        let upgrade_url = format!("http://127.0.0.1:{port}/upgrade");
        let site_http = match host
            .ensure_renderer(tab, &upgrade_url, (800.0, 600.0))
            .await
            .expect("spawn http renderer")
        {
            EnsureOutcome::Spawned { site, .. } | EnsureOutcome::Reused { site, .. } => site,
            EnsureOutcome::SharedTrusted { .. } => panic!("unexpected"),
        };
        assert_eq!(site_http, format!("http://127.0.0.1:{port}"));

        let (target, redirecting) = loop {
            match host.next_message(&site_http).await.expect("ipc") {
                IPCMessage::RendererToBrowser(RendererToBrowser::NavigationRedirect {
                    url,
                    redirecting_url,
                    ..
                }) => break (url, redirecting_url),
                IPCMessage::RendererToBrowser(RendererToBrowser::Frame { .. })
                | IPCMessage::RendererToBrowser(RendererToBrowser::NavigateComplete { .. }) => {
                    panic!("http renderer must not follow http->https upgrade in-client");
                }
                _ => continue,
            }
        };
        assert_eq!(target, format!("https://127.0.0.1:{port}/secure"));
        assert_eq!(redirecting, upgrade_url);

        // Moving to the https target attaches the tab to the
        // https site's renderer process.
        let site_https = match host
            .ensure_renderer_from(tab, &target, (800.0, 600.0), Some(&redirecting))
            .await
            .expect("spawn https renderer")
        {
            EnsureOutcome::Spawned { site, .. } | EnsureOutcome::Reused { site, .. } => site,
            EnsureOutcome::SharedTrusted { .. } => panic!("unexpected"),
        };
        assert_eq!(site_https, format!("https://127.0.0.1:{port}"));
        assert_ne!(site_http, site_https);
        assert_eq!(host.site_for_tab(tab), Some(site_https.as_str()));

        host.shutdown().await;
    });
}

#[test]
fn destination_document_keeps_its_own_lna_permissions() {
    // Because the origin renderer stops at the cross-origin
    // redirect without dialling the destination, the
    // destination renderer's Initiator only ever dials its
    // own site and retains its LNA permission eligibility.
    let lna = LocalNetworkAccess::interactive(None);
    let dest_site = "https://dest.example:443";
    let dest_initiator = Initiator::new(dest_site);
    let public_ip: IpAddr = "93.184.216.34".parse().unwrap();
    let loopback_ip: IpAddr = "127.0.0.1".parse().unwrap();

    dest_initiator.record_navigation("dest.example", 443, public_ip);
    assert_eq!(
        lna.check(&dest_initiator, TabId(1), &[loopback_ip]),
        Access::Pending
    );
    let prompt = lna.current_prompt().expect("LNA prompt for destination");
    assert_eq!(prompt.origin, dest_site);
    assert_eq!(prompt.permission, NetworkPermission::LoopbackNetwork);
    lna.answer(&prompt, PromptAnswer::Allow);
    assert_eq!(
        lna.check(&dest_initiator, TabId(1), &[loopback_ip]),
        Access::Allowed
    );
}

#[test]
fn same_origin_redirects_stay_in_client_and_cumulative_limit_applies() {
    let port = start_redirect_server();
    let mut app = ephemeral_shell();

    // Same-origin redirect follows in-client and commits.
    app.navigate_to(&format!("http://127.0.0.1:{port}/same-1"))
        .expect("navigate same-origin");
    settle(&mut app);
    assert_eq!(app.navigation_error(), None);
    assert_eq!(app.find_text("same-origin-ok").1, 1);

    // Cross-origin redirect loop hits the cumulative 5-hop limit.
    app.navigate_to(&format!("http://127.0.0.1:{port}/bounce-a"))
        .expect("navigate loop");
    settle(&mut app);
    assert!(
        app.navigation_error().is_some(),
        "cross-origin redirect loop must fail after 5 hops"
    );
}

#[test]
fn redirected_external_script_executes() {
    let port = start_redirect_server();
    let mut app = ephemeral_shell();

    app.navigate_to(&format!("http://127.0.0.1:{port}/script-redirect-page"))
        .expect("navigate script-redirect-page");
    settle(&mut app);
    assert_eq!(app.navigation_error(), None);
    assert_eq!(app.find_text("script-redirected-ok").1, 1);
    assert_eq!(app.find_text("before").1, 0);
}

#[test]
fn mixed_same_and_cross_site_chain_over_five_hops_is_refused() {
    let port = start_redirect_server();
    let mut app = ephemeral_shell();

    // 4 total hops across a swap (1 same-origin + 1 cross-origin + 2 same-origin) succeeds.
    app.navigate_to(&format!("http://127.0.0.1:{port}/mixed-5-ok-1"))
        .expect("navigate 4-hop mixed chain");
    settle(&mut app);
    assert_eq!(app.navigation_error(), None);
    assert_eq!(app.find_text("mixed-5-ok").1, 1);

    // 6 total hops across a swap (3 same-origin + 1 cross-origin + 2 same-origin)
    // exceeds the cumulative 5-hop limit and is refused.
    app.navigate_to(&format!("http://127.0.0.1:{port}/mixed-0"))
        .expect("navigate 6-hop mixed chain");
    settle(&mut app);
    let err = app
        .navigation_error()
        .expect("6-hop mixed chain must be refused");
    assert!(
        err.contains("too many redirects"),
        "expected redirect-limit failure, got: {err}"
    );
    assert_eq!(app.find_text("should-not-reach").1, 0);
}
