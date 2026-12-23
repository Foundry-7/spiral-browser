//! Integration test: agent/MCP page sessions run in
//! renderer processes, not the browser process (M3-27,
//! wave I-4).
//!
//! Drives an [`AgentPageSession`] directly: navigate must
//! spawn the per-site renderer, and snapshot/click/type/
//! submit/signals must come back from that process's DOM
//! over IPC. The browser process never fetches or parses
//! the page bytes here — the server's only evidence is
//! the requests the renderer (via the broker) made, and
//! every fact below is read back through the IPC round
//! trip. The bridge-level flows (gate, approvals, ledger)
//! over this same session type are covered by
//! `mcp_stdio.rs` / `mcp_http.rs` /
//! `agent_trust_from_origin.rs`.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use spiral_browser::mcp::{located_renderer_program, AgentPageSession, AgentRendererConfig};
use spiral_net::EgressPolicy;

const PAGE_HTML: &str = "<html><head><title>Agent Fixture</title></head>\
    <body><div id=\"app\">AgentProofContent</div>\
    <form id=\"login\" action=\"/submit\" method=\"get\">\
    <input id=\"q\" name=\"q\" value=\"\">\
    <button id=\"go\" type=\"submit\">Go</button></form></body></html>";

const SUBMITTED_HTML: &str = "<html><head><title>Submitted</title></head>\
    <body><p>FormSubmittedOk</p></body></html>";

const CSP_FORM_HTML: &str = "<html><head><title>CSP Form</title></head>\
    <body><div id=\"app\">BeforePost</div>\
    <form id=\"f\" action=\"/submit\" method=\"post\">\
    <input name=\"q\" value=\"x\"></form></body></html>";

const CSP_GET_FORM_HTML: &str = "<html><head><title>CSP Get Form</title></head>\
    <body><div id=\"app\">BeforePost</div>\
    <form id=\"f\" action=\"/submit\" method=\"get\">\
    <input name=\"q\" value=\"x\"></form></body></html>";

const POST_FORM_HTML: &str = "<html><head><title>Post Form</title></head>\
    <body><div id=\"app\">PostFormContent</div>\
    <form id=\"f\" action=\"/submitted\" method=\"post\">\
    <input name=\"q\" value=\"x\"></form></body></html>";

const CSP_POST_HTML: &str = "<html><head><title>CSP Post</title></head>\
    <body><div id=\"app\">BeforePost</div>\
    <form id=\"f\" action=\"/submit\" method=\"post\">\
    <input name=\"q\" value=\"x\"></form></body></html>";

/// Loopback server recording requested paths.
struct FixtureServer {
    port: u16,
    paths: Arc<Mutex<Vec<String>>>,
}

impl FixtureServer {
    fn start(marker: &str) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind fixture server");
        let port = listener.local_addr().expect("fixture addr").port();
        let paths = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&paths);
        let marker = marker.to_string();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                let mut buf = [0u8; 4096];
                let mut received: Vec<u8> = Vec::new();
                let mut header_done = false;
                while !header_done {
                    match stream.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            received.extend_from_slice(&buf[..n]);
                            header_done = received.windows(4).any(|w| w == b"\r\n\r\n");
                        }
                    }
                }
                let request = String::from_utf8_lossy(&received).into_owned();
                let path = request.split_whitespace().nth(1).unwrap_or("/").to_string();
                recorded.lock().expect("paths lock").push(path.clone());
                let (status, body, extra) = if path == "/bad" {
                    (
                        "500 Internal Server Error",
                        // Empty: a body would be shown as a page.
                        String::new(),
                        String::new(),
                    )
                } else if path == "/csp-form" {
                    (
                        "200 OK",
                        CSP_FORM_HTML.to_string(),
                        "content-security-policy: form-action 'none'\r\n".to_string(),
                    )
                } else if path == "/csp-get-form" {
                    (
                        "200 OK",
                        CSP_GET_FORM_HTML.to_string(),
                        "content-security-policy: form-action 'none'\r\n".to_string(),
                    )
                } else if path == "/csp-default-post" {
                    (
                        "200 OK",
                        CSP_FORM_HTML.to_string(),
                        "content-security-policy: default-src 'none'\r\n".to_string(),
                    )
                } else if path == "/post-form" {
                    ("200 OK", POST_FORM_HTML.to_string(), String::new())
                } else if path == "/csp-post-page" {
                    (
                        "200 OK",
                        CSP_POST_HTML.to_string(),
                        "content-security-policy: script-src 'none'\r\n".to_string(),
                    )
                } else if path.starts_with("/submit") {
                    ("200 OK", SUBMITTED_HTML.to_string(), String::new())
                } else {
                    (
                        "200 OK",
                        PAGE_HTML.replace("AgentProofContent", &marker),
                        String::new(),
                    )
                };
                let response = format!(
                    "HTTP/1.1 {status}\r\ncontent-type: text/html\r\ncontent-length: {}\r\nconnection: close\r\n{extra}\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes());
            }
        });
        Self { port, paths }
    }

    fn url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}{path}", self.port)
    }

    fn saw(&self, path: &str) -> bool {
        self.paths
            .lock()
            .expect("paths lock")
            .iter()
            .any(|seen| seen == path)
    }
}

fn loopback_session(ports: &[u16]) -> AgentPageSession {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    AgentPageSession::with_config(AgentRendererConfig {
        program: located_renderer_program(),
        runtime_dir: std::env::temp_dir().join(format!(
            "spiral-agent-isolation-{}-{seq}",
            std::process::id()
        )),
        profile_dir: None,
        cookie_store: None,
        broker_egress: Some(
            EgressPolicy::confined()
                .with_allowed_hosts(["127.0.0.1"])
                .with_allowed_ports(ports.iter().copied())
                .with_loopback_allowed(true),
        ),
    })
    .expect("agent session")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn agent_navigate_spawns_renderer_and_actions_run_there() {
    let server = FixtureServer::start("AgentProofContent");
    let mut session = loopback_session(&[server.port]);

    assert_eq!(
        session.renderer_count().await,
        0,
        "no renderer exists before the first navigation"
    );
    assert!(
        session.snapshot(None).await.is_err(),
        "snapshot before navigate is NoPage, not an empty page"
    );

    let loaded = session
        .navigate(&server.url("/page"))
        .await
        .expect("navigate in renderer");
    assert!(loaded.contains("loaded"), "{loaded}");
    assert_eq!(
        session.renderer_count().await,
        1,
        "MCP navigate spawns the per-site renderer"
    );
    assert_eq!(
        session.current_final_url(),
        Some(server.url("/page").as_str())
    );
    assert_eq!(session.document_title().as_deref(), Some("Agent Fixture"));
    assert!(server.saw("/page"), "the renderer fetched the page");

    let snapshot = session.snapshot(None).await.expect("snapshot");
    assert!(
        snapshot.contains("AgentProofContent"),
        "snapshot text is produced in the renderer: {snapshot}"
    );

    let signals = session.page_signals().await.expect("signals");
    assert_eq!(signals.origin_host, "127.0.0.1");
    assert_eq!(signals.forms.len(), 1, "one form on the fixture page");
    assert_eq!(signals.forms[0].field_count, 1);
    assert!(!signals.forms[0].has_password_field);

    let clicked = session.click("#go").await.expect("click");
    assert!(clicked.contains("clicked"), "{clicked}");
    assert_eq!(
        session
            .attribute("#go", "data-spiral-clicked")
            .await
            .expect("attribute"),
        Some("true".to_string()),
        "the click mutation is read back from the renderer DOM"
    );

    session.type_text("#q", "hello").await.expect("type");
    let submitted = session.submit_form("#login").await.expect("submit");
    assert!(submitted.contains("loaded"), "{submitted}");
    assert!(
        session
            .current_final_url()
            .is_some_and(|url| url.contains("/submit?q=hello")),
        "submit navigated in the renderer: {:?}",
        session.current_final_url()
    );
    let after = session.snapshot(None).await.expect("post-submit snapshot");
    assert!(
        after.contains("FormSubmittedOk"),
        "post-submit DOM is the renderer's new page: {after}"
    );
}

/// Review round 1 regression: a failed cross-site
/// navigation must never leave the browser's trusted
/// facts describing page A while actions land on page
/// B's stale renderer DOM. The worker rolls back to
/// the last committed page (or clears to no-page).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failed_cross_site_navigation_rolls_back_to_committed_page() {
    let server_b = FixtureServer::start("SITE_B_CONTENT");
    let server_a = FixtureServer::start("SITE_A_CONTENT");
    let mut session = loopback_session(&[server_a.port, server_b.port]);

    session
        .navigate(&server_b.url("/page"))
        .await
        .expect("navigate B");
    // Same-site failure: previous page stays current.
    let err = session
        .navigate(&server_b.url("/bad"))
        .await
        .expect_err("500 must fail the navigation");
    assert!(
        matches!(err, spiral_browser::McpSessionError::BadStatus(500, _)),
        "typed navigation failure survives the trip: {err:?}"
    );
    let snap = session
        .snapshot(None)
        .await
        .expect("snapshot after same-site failure");
    assert!(snap.contains("SITE_B_CONTENT"), "still on B: {snap}");

    session
        .navigate(&server_a.url("/page"))
        .await
        .expect("navigate A");
    // Cross-site failure: rollback must restore A, and
    // actions must target A — never B's stale DOM.
    let err = session
        .navigate(&server_b.url("/bad"))
        .await
        .expect_err("cross-site 500 must fail");
    assert!(
        matches!(err, spiral_browser::McpSessionError::BadStatus(500, _)),
        "typed failure after rollback too: {err:?}"
    );
    assert_eq!(
        session.current_final_url(),
        Some(server_a.url("/page").as_str()),
        "browser facts still describe A after the failed B navigation"
    );
    let snap = session
        .snapshot(None)
        .await
        .expect("snapshot after rollback");
    assert!(snap.contains("SITE_A_CONTENT"), "actions land on A: {snap}");
    session.click("#go").await.expect("click still works on A");
    assert_eq!(
        session
            .attribute("#go", "data-spiral-clicked")
            .await
            .expect("attribute"),
        Some("true".to_string())
    );
}

/// Review round 1 regression: a POST form submission is
/// governed by `form-action`, not the submitting page's
/// `script-src` subresource context, and the response
/// page becomes current with its own policies/scripts.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn csp_script_src_none_page_can_still_post_its_form() {
    let server = FixtureServer::start("AgentProofContent");
    let mut session = loopback_session(&[server.port]);
    session
        .navigate(&server.url("/csp-post-page"))
        .await
        .expect("navigate CSP page");
    let submitted = session
        .submit_form("#f")
        .await
        .expect("POST submits despite script-src 'none'");
    assert!(submitted.contains("submitted"), "{submitted}");
    let snap = session.snapshot(None).await.expect("snapshot after POST");
    assert!(
        snap.contains("FormSubmittedOk"),
        "POST response page is current: {snap}"
    );
}

/// Review round 2 regression: a same-site failed
/// navigation must restore the retained page's document
/// security context, so a later POST is still judged by
/// that page's `form-action` policy (not dropped into a
/// grant-less navigation connect or empty policies).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failed_navigation_restores_context_for_later_post() {
    let server = FixtureServer::start("AgentProofContent");
    let mut session = loopback_session(&[server.port]);
    session
        .navigate(&server.url("/csp-form"))
        .await
        .expect("navigate CSP form page");
    let first = session
        .submit_form("#f")
        .await
        .expect_err("form-action 'none' blocks the POST");
    assert!(first.to_string().contains("form-action"), "{first}");

    let nav_err = session
        .navigate(&server.url("/bad"))
        .await
        .expect_err("500 fails");
    assert!(matches!(
        nav_err,
        spiral_browser::McpSessionError::BadStatus(500, _)
    ));

    let second = session
        .submit_form("#f")
        .await
        .expect_err("retained page policy still blocks after failed nav");
    let text = second.to_string();
    assert!(text.contains("form-action"), "{text}");
    assert!(
        !text.contains("no navigation in flight"),
        "context restored, not left as the failed navigation's: {text}"
    );
    let snap = session.snapshot(None).await.expect("snapshot");
    assert!(snap.contains("BeforePost"), "retained page: {snap}");
}

/// Review round 2 regression: GET form submissions are
/// judged by the submitting document's `form-action`
/// before the browser drives the navigation.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn get_form_respects_form_action_none() {
    let server = FixtureServer::start("AgentProofContent");
    let mut session = loopback_session(&[server.port]);
    session
        .navigate(&server.url("/csp-get-form"))
        .await
        .expect("navigate CSP GET form page");
    let err = session
        .submit_form("#f")
        .await
        .expect_err("form-action 'none' blocks the GET submission");
    assert!(err.to_string().contains("form-action"), "{err}");
    let snap = session.snapshot(None).await.expect("snapshot");
    assert!(snap.contains("BeforePost"), "did not navigate away: {snap}");
}

/// Review round 2 regression: `form-action` does not fall
/// back to `default-src` — a page with only
/// `default-src 'none'` can still POST its form.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn post_allowed_when_only_default_src_none() {
    let server = FixtureServer::start("AgentProofContent");
    let mut session = loopback_session(&[server.port]);
    session
        .navigate(&server.url("/csp-default-post"))
        .await
        .expect("navigate default-src page");
    let submitted = session
        .submit_form("#f")
        .await
        .expect("POST allowed: no form-action directive");
    assert!(submitted.contains("submitted"), "{submitted}");
    let snap = session.snapshot(None).await.expect("snapshot after POST");
    assert!(snap.contains("FormSubmittedOk"), "{snap}");
}

/// Review round 2 regression: a successful POST commits
/// the submitted page in the worker's rollback
/// bookkeeping, so a later failed cross-site navigation
/// rolls back to the submitted page, not the pre-POST one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn post_then_failed_cross_site_rolls_back_to_submitted_page() {
    let server_a = FixtureServer::start("AgentProofContent");
    let server_b = FixtureServer::start("AgentProofContent");
    let mut session = loopback_session(&[server_a.port, server_b.port]);
    session
        .navigate(&server_a.url("/post-form"))
        .await
        .expect("navigate A post form");
    let submitted = session.submit_form("#f").await.expect("POST submits");
    assert!(submitted.contains("submitted"), "{submitted}");
    assert_eq!(
        session.current_final_url(),
        Some(server_a.url("/submitted").as_str())
    );

    let err = session
        .navigate(&server_b.url("/bad"))
        .await
        .expect_err("cross-site 500 fails");
    assert!(matches!(
        err,
        spiral_browser::McpSessionError::BadStatus(500, _)
    ));

    assert_eq!(
        session.current_final_url(),
        Some(server_a.url("/submitted").as_str()),
        "rollback target is the submitted page, not the pre-POST form"
    );
    let snap = session
        .snapshot(None)
        .await
        .expect("snapshot after rollback");
    assert!(snap.contains("FormSubmittedOk"), "{snap}");
}
