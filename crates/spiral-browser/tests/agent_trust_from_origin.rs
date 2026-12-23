//! Provenance (ADR-0009): end-to-end agent-trust-from-origin
//! tests (M3-20, ADR 0036). An MCP bridge whose operator list
//! enrols origin A must judge every tool call at the trust of
//! the page it acts on: navigating to unenrolled origin B
//! drops mutating tools to Deny, a redirect settling on B
//! never inherits A's enrolment, a held approval cannot spend
//! on an unenrolled page, and the ledger records the trust
//! actually used. Hermetic: loopback fixture servers on
//! ephemeral ports (distinct ports are distinct origins) plus
//! the in-memory duplex MCP transport; no external network.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use rmcp::model::{CallToolRequestParams, ClientConfig, ContentBlock};
use serde_json::{json, Map, Value};
use spiral_agent::AgentMode;
use spiral_browser::mcp::{located_renderer_program, AgentPageSession, AgentRendererConfig};
use spiral_browser::{AgentRuntime, McpBridge};
use spiral_net::EgressPolicy;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const PAGE_HTML: &str = "<html><head><title>Fixture</title></head><body><h1>Hello MCP</h1>\
<form id=\"login\" action=\"/submit\" method=\"get\">\
<input name=\"q\" value=\"seed\">\
<button id=\"go\" type=\"submit\">Go</button></form></body></html>";

/// Loopback fixture server: serves `PAGE_HTML`, except that
/// when `redirect_to` is set, a `/redir` path answers 302 to
/// `http://127.0.0.1:{redirect_to}/page` (the open-redirector
/// shape: enrolled origin A settling on origin B).
async fn spawn_fixture_server(redirect_to: Option<u16>) -> (u16, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind fixture");
    let port = listener.local_addr().expect("addr").port();
    let server = tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            tokio::spawn(async move {
                let mut buf = vec![0u8; 8192];
                let read = socket.read(&mut buf).await.unwrap_or(0);
                let request = String::from_utf8_lossy(&buf[..read]).to_string();
                let response = if request.contains("/redir") {
                    match redirect_to {
                        Some(target_port) => format!(
                            "HTTP/1.1 302 Found\r\nlocation: http://127.0.0.1:{target_port}/page\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
                        ),
                        None => format!(
                            "HTTP/1.1 200 OK\r\ncontent-type: text/html\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                            PAGE_HTML.len(),
                            PAGE_HTML
                        ),
                    }
                } else {
                    format!(
                        "HTTP/1.1 200 OK\r\ncontent-type: text/html\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                        PAGE_HTML.len(),
                        PAGE_HTML
                    )
                };
                let _ = socket.write_all(response.as_bytes()).await;
            });
        }
    });
    (port, server)
}

fn loopback_session(ports: &[u16]) -> AgentPageSession {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    AgentPageSession::with_config(AgentRendererConfig {
        program: located_renderer_program(),
        runtime_dir: std::env::temp_dir()
            .join(format!("spiral-agent-trust-{}-{seq}", std::process::id())),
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

fn temp_runtime(name: &str) -> (Arc<AgentRuntime>, PathBuf) {
    let dir = std::env::temp_dir().join(format!("spiral-trust-test-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    let runtime = Arc::new(AgentRuntime::open(dir.join("ledger.jsonl")).expect("open runtime"));
    (runtime, dir)
}

fn result_text(result: &rmcp::model::CallToolResult) -> String {
    result
        .content
        .iter()
        .filter_map(|block| match block {
            ContentBlock::Text(text) => Some(text.text.clone()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn args(value: Value) -> Map<String, Value> {
    value.as_object().cloned().expect("args object")
}

/// Serve `bridge` on an in-memory duplex MCP transport and
/// return the client peer handle a test drives calls through.
async fn duplex_peer(
    bridge: Arc<McpBridge>,
) -> (
    rmcp::service::RunningService<rmcp::RoleClient, ClientConfig>,
    tokio::task::JoinHandle<()>,
) {
    let (client_end, server_end) = tokio::io::duplex(65_536);
    let (server_read, server_write) = tokio::io::split(server_end);
    let server = tokio::spawn(async move {
        let running = rmcp::serve_server(bridge.handler(), (server_read, server_write))
            .await
            .expect("serve mcp");
        running.waiting().await.expect("server loop");
    });
    let (client_read, client_write) = tokio::io::split(client_end);
    let client = rmcp::serve_client(ClientConfig::default(), (client_read, client_write))
        .await
        .expect("mcp client");
    (client, server)
}

fn ask_reference(result: &rmcp::model::CallToolResult) -> String {
    let text = result_text(result);
    let ask_json: Value = serde_json::from_str(&text).expect("ask JSON");
    ask_json["approval_ref"]
        .as_str()
        .expect("approval ref")
        .to_string()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn trust_follows_the_page_across_navigations() {
    let (port_a, fixture_a) = spawn_fixture_server(None).await;
    let (port_b, fixture_b) = spawn_fixture_server(None).await;
    let origin_a = format!("http://127.0.0.1:{port_a}");
    let origin_b = format!("http://127.0.0.1:{port_b}");
    let (runtime, dir) = temp_runtime("follows-page");
    // The operator enrols origin A only.
    let bridge = McpBridge::new(
        runtime.clone(),
        loopback_session(&[port_a, port_b]),
        vec![origin_a.clone()],
        AgentMode::Act,
    );
    let (client, server) = duplex_peer(bridge.clone()).await;
    let peer = client.peer().clone();
    let call = |name: &'static str, arguments: Value| {
        let peer = peer.clone();
        async move {
            tokio::time::timeout(
                Duration::from_secs(15),
                peer.call_tool(CallToolRequestParams::new(name).with_arguments(args(arguments))),
            )
            .await
            .expect("call within timeout")
            .expect("tool call")
        }
    };

    // On enrolled origin A the mutating click reaches Ask.
    let nav = call("navigate", json!({"url": format!("{origin_a}/page")})).await;
    assert_ne!(
        nav.is_error,
        Some(true),
        "navigate A: {}",
        result_text(&nav)
    );
    let click = call("click", json!({"selector": "#go"})).await;
    assert_eq!(click.is_error, Some(true));
    assert!(
        result_text(&click).contains("approval_required"),
        "click asks on enrolled A: {}",
        result_text(&click)
    );
    {
        let mut session = bridge.session().lock().await;
        assert_eq!(
            session
                .attribute("#go", "data-spiral-clicked")
                .await
                .expect("attr"),
            None,
            "nothing executed before grant"
        );
    }

    // Navigate to unenrolled origin B: the same mutating tool
    // is now denied outright — the bridge was built enroling
    // A, but trust derives from the page, not the build.
    let nav = call("navigate", json!({"url": format!("{origin_b}/page")})).await;
    assert_ne!(
        nav.is_error,
        Some(true),
        "navigate B: {}",
        result_text(&nav)
    );
    let click = call("click", json!({"selector": "#go"})).await;
    assert_eq!(click.is_error, Some(true));
    let denied_text = result_text(&click);
    assert!(
        denied_text.contains("denied by policy"),
        "click denied on unenrolled B: {denied_text}"
    );
    assert!(
        !denied_text.contains("approval_required"),
        "denied, not asked, on B: {denied_text}"
    );
    {
        let mut session = bridge.session().lock().await;
        assert_eq!(session.current_origin().as_deref(), Some(origin_b.as_str()));
        assert_eq!(
            session
                .attribute("#go", "data-spiral-clicked")
                .await
                .expect("attr"),
            None,
            "denied click executed nothing"
        );
    }

    // Back on enrolled A the click returns to Ask, and the
    // operator-granted retry executes.
    let nav = call("navigate", json!({"url": format!("{origin_a}/page")})).await;
    assert_ne!(
        nav.is_error,
        Some(true),
        "navigate back: {}",
        result_text(&nav)
    );
    let click = call("click", json!({"selector": "#go"})).await;
    assert!(
        result_text(&click).contains("approval_required"),
        "click asks again on A: {}",
        result_text(&click)
    );
    let reference = ask_reference(&click);
    assert!(bridge.operator_grant(&reference), "operator grant");
    let executed = call(
        "click",
        json!({"selector": "#go", "__spiral_approval_ref": reference}),
    )
    .await;
    assert_ne!(
        executed.is_error,
        Some(true),
        "granted click executes: {}",
        result_text(&executed)
    );
    {
        let mut session = bridge.session().lock().await;
        assert_eq!(
            session
                .attribute("#go", "data-spiral-clicked")
                .await
                .expect("attr"),
            Some("true".to_string())
        );
    }

    client.cancel().await.expect("client cancel");
    server.abort();
    fixture_a.abort();
    fixture_b.abort();

    // The ledger records the trust actually used per call:
    // four executions (three navigations + the approved
    // click), including the navigate-back authorised at
    // Untrusted while the session sat on B, and the approved
    // click at Trusted on A. No payload text is retained.
    let ledger_text = std::fs::read_to_string(dir.join("ledger.jsonl")).expect("read ledger");
    assert!(
        ledger_text.contains("complete:trust=Trusted"),
        "trusted executions ledgered: {ledger_text}"
    );
    assert!(
        ledger_text.contains("complete:trust=Untrusted"),
        "untrusted-authorised executions ledgered: {ledger_text}"
    );
    assert!(!ledger_text.contains("#go"), "ledger is digest-only");
    assert_eq!(runtime.ledger().verify().expect("verify"), 4);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn redirect_final_origin_never_inherits_requested_trust() {
    // B serves first so A's fixture can redirect to it.
    let (port_b, fixture_b) = spawn_fixture_server(None).await;
    let (port_a, fixture_a) = spawn_fixture_server(Some(port_b)).await;
    let origin_a = format!("http://127.0.0.1:{port_a}");
    let origin_b = format!("http://127.0.0.1:{port_b}");
    let (runtime, dir) = temp_runtime("redirect-final");
    // Only the requested origin A is enrolled.
    let bridge = McpBridge::new(
        runtime,
        loopback_session(&[port_a, port_b]),
        vec![origin_a.clone()],
        AgentMode::Act,
    );
    let (client, server) = duplex_peer(bridge.clone()).await;
    let peer = client.peer().clone();
    let call = |name: &'static str, arguments: Value| {
        let peer = peer.clone();
        async move {
            tokio::time::timeout(
                Duration::from_secs(15),
                peer.call_tool(CallToolRequestParams::new(name).with_arguments(args(arguments))),
            )
            .await
            .expect("call within timeout")
            .expect("tool call")
        }
    };

    // Navigate to enrolled A's open redirector; the fetch
    // settles on unenrolled B.
    let nav = call("navigate", json!({"url": format!("{origin_a}/redir")})).await;
    assert_ne!(
        nav.is_error,
        Some(true),
        "redirect navigation loads: {}",
        result_text(&nav)
    );
    {
        let session = bridge.session().lock().await;
        assert_eq!(
            session.current_final_url(),
            Some(format!("{origin_b}/page").as_str()),
            "the fetch settled on B"
        );
    }

    // The requested origin was enrolled, but the content is
    // B's: the mutating click denies rather than asks.
    let click = call("click", json!({"selector": "#go"})).await;
    assert_eq!(click.is_error, Some(true));
    let denied_text = result_text(&click);
    assert!(
        denied_text.contains("denied by policy"),
        "click denied after redirect to B: {denied_text}"
    );
    assert!(
        !denied_text.contains("approval_required"),
        "must not ask at the requested origin's trust: {denied_text}"
    );

    client.cancel().await.expect("client cancel");
    server.abort();
    fixture_a.abort();
    fixture_b.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn held_approval_cannot_spend_on_an_untrusted_page() {
    let (port_a, fixture_a) = spawn_fixture_server(None).await;
    let (port_b, fixture_b) = spawn_fixture_server(None).await;
    let origin_a = format!("http://127.0.0.1:{port_a}");
    let origin_b = format!("http://127.0.0.1:{port_b}");
    let (runtime, dir) = temp_runtime("held-approval");
    let bridge = McpBridge::new(
        runtime,
        loopback_session(&[port_a, port_b]),
        vec![origin_a.clone()],
        AgentMode::Act,
    );
    let (client, server) = duplex_peer(bridge.clone()).await;
    let peer = client.peer().clone();
    let call = |name: &'static str, arguments: Value| {
        let peer = peer.clone();
        async move {
            tokio::time::timeout(
                Duration::from_secs(15),
                peer.call_tool(CallToolRequestParams::new(name).with_arguments(args(arguments))),
            )
            .await
            .expect("call within timeout")
            .expect("tool call")
        }
    };

    // Ask and operator grant on enrolled A.
    let nav = call("navigate", json!({"url": format!("{origin_a}/page")})).await;
    assert_ne!(
        nav.is_error,
        Some(true),
        "navigate A: {}",
        result_text(&nav)
    );
    let click = call("click", json!({"selector": "#go"})).await;
    let reference = ask_reference(&click);
    assert!(bridge.operator_grant(&reference), "operator grant");

    // The page moves to unenrolled B (plain navigation is
    // allowed everywhere): the held, granted approval must
    // not execute there, and presenting it must not burn it.
    let nav = call("navigate", json!({"url": format!("{origin_b}/page")})).await;
    assert_ne!(
        nav.is_error,
        Some(true),
        "navigate B: {}",
        result_text(&nav)
    );
    let retry = call(
        "click",
        json!({"selector": "#go", "__spiral_approval_ref": reference.clone()}),
    )
    .await;
    assert_eq!(retry.is_error, Some(true));
    assert!(
        result_text(&retry).contains("untrusted origin"),
        "held approval refused on B: {}",
        result_text(&retry)
    );
    {
        let mut session = bridge.session().lock().await;
        assert_eq!(
            session
                .attribute("#go", "data-spiral-clicked")
                .await
                .expect("attr"),
            None,
            "held approval executed nothing on B"
        );
    }

    // Back on enrolled A, the same still-released reference
    // executes exactly once.
    let nav = call("navigate", json!({"url": format!("{origin_a}/page")})).await;
    assert_ne!(
        nav.is_error,
        Some(true),
        "navigate back: {}",
        result_text(&nav)
    );
    let retry = call(
        "click",
        json!({"selector": "#go", "__spiral_approval_ref": reference}),
    )
    .await;
    assert_ne!(
        retry.is_error,
        Some(true),
        "held approval executes back on A: {}",
        result_text(&retry)
    );
    {
        let mut session = bridge.session().lock().await;
        assert_eq!(
            session
                .attribute("#go", "data-spiral-clicked")
                .await
                .expect("attr"),
            Some("true".to_string())
        );
    }

    client.cancel().await.expect("client cancel");
    server.abort();
    fixture_a.abort();
    fixture_b.abort();
    let _ = std::fs::remove_dir_all(&dir);
}
