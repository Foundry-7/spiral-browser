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

/// Loopback server recording requested paths.
struct FixtureServer {
    port: u16,
    paths: Arc<Mutex<Vec<String>>>,
}

impl FixtureServer {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind fixture server");
        let port = listener.local_addr().expect("fixture addr").port();
        let paths = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&paths);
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
                let body = if path.starts_with("/submit") {
                    SUBMITTED_HTML
                } else {
                    PAGE_HTML
                };
                let response = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: text/html\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                    body.len(),
                    body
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

fn loopback_session(port: u16) -> AgentPageSession {
    AgentPageSession::with_config(AgentRendererConfig {
        program: located_renderer_program(),
        runtime_dir: std::env::temp_dir().join(format!(
            "spiral-agent-isolation-{}-{port}",
            std::process::id()
        )),
        profile_dir: None,
        broker_egress: Some(
            EgressPolicy::confined()
                .with_allowed_hosts(["127.0.0.1"])
                .with_allowed_ports([port])
                .with_loopback_allowed(true),
        ),
    })
    .expect("agent session")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn agent_navigate_spawns_renderer_and_actions_run_there() {
    let server = FixtureServer::start();
    let mut session = loopback_session(server.port);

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
