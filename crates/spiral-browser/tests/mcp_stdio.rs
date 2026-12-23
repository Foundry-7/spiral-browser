//! Provenance (ADR-0009): end-to-end MCP stdio tests for the
//! browser-process server (M2-21 Slice 1). Loopback HTTP
//! fixture + in-memory duplex MCP transport; no external
//! network.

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

async fn spawn_fixture_server() -> (u16, tokio::task::JoinHandle<()>) {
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
                let (status, body) = if request.contains("/submit") {
                    (
                        200,
                        "<html><body><p>submitted</p></body></html>".to_string(),
                    )
                } else if request.contains("/api/messages") {
                    (200, "{}".to_string())
                } else {
                    (200, PAGE_HTML.to_string())
                };
                let response = format!(
                    "HTTP/1.1 {status} OK\r\ncontent-type: text/html\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = socket.write_all(response.as_bytes()).await;
            });
        }
    });
    (port, server)
}

fn loopback_session(port: u16) -> AgentPageSession {
    AgentPageSession::with_config(AgentRendererConfig {
        program: located_renderer_program(),
        runtime_dir: std::env::temp_dir()
            .join(format!("spiral-agent-stdio-{}-{port}", std::process::id())),
        profile_dir: None,
        cookie_store: None,
        broker_egress: Some(
            EgressPolicy::confined()
                .with_allowed_hosts(["127.0.0.1"])
                .with_allowed_ports([port])
                .with_loopback_allowed(true),
        ),
    })
    .expect("agent session")
}

fn temp_runtime(name: &str) -> (Arc<AgentRuntime>, PathBuf) {
    let dir = std::env::temp_dir().join(format!("spiral-mcp-test-{name}-{}", std::process::id()));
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_stdio_end_to_end_gate_flow() {
    let (port, fixture) = spawn_fixture_server().await;
    let (runtime, dir) = temp_runtime("e2e");
    let bridge = McpBridge::new(
        runtime.clone(),
        loopback_session(port),
        vec![format!("http://127.0.0.1:{port}")],
        AgentMode::Act,
    );

    let (client_end, server_end) = tokio::io::duplex(65_536);
    let (server_read, server_write) = tokio::io::split(server_end);
    let server = tokio::spawn({
        let handler = bridge.handler();
        async move {
            let running = rmcp::serve_server(handler, (server_read, server_write))
                .await
                .expect("serve mcp");
            running.waiting().await.expect("server loop");
        }
    });
    let (client_read, client_write) = tokio::io::split(client_end);
    let client = rmcp::serve_client(ClientConfig::default(), (client_read, client_write))
        .await
        .expect("mcp client");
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
        }
    };

    // list_tools: exactly the registered browser tools.
    let tools = tokio::time::timeout(Duration::from_secs(15), peer.list_tools(None))
        .await
        .expect("list within timeout")
        .expect("list tools");
    let mut names: Vec<String> = tools
        .tools
        .iter()
        .map(|tool| tool.name.to_string())
        .collect();
    names.sort();
    assert_eq!(
        names,
        vec![
            "click",
            "navigate",
            "send_message",
            "snapshot",
            "submit_form",
            "type_text"
        ]
    );

    // navigate + snapshot (Allow path).
    let nav = call(
        "navigate",
        json!({"url": format!("http://127.0.0.1:{port}/page")}),
    )
    .await;
    let nav = nav.expect("navigate call");
    assert_ne!(nav.is_error, Some(true), "navigate: {}", result_text(&nav));
    let snap = call("snapshot", json!({})).await.expect("snapshot call");
    assert_ne!(
        snap.is_error,
        Some(true),
        "snapshot: {}",
        result_text(&snap)
    );
    assert!(result_text(&snap).contains("Hello MCP"), "snapshot text");

    // click (Mutating, Unverified+Act → Ask): nothing executes.
    let click = call("click", json!({"selector": "#go"}))
        .await
        .expect("click ask");
    assert_eq!(click.is_error, Some(true));
    let ask_text = result_text(&click);
    assert!(
        ask_text.contains("approval_required"),
        "ask payload: {ask_text}"
    );
    let ask_json: Value = serde_json::from_str(&ask_text).expect("ask JSON");
    let reference = ask_json["approval_ref"]
        .as_str()
        .expect("approval ref")
        .to_string();
    assert!(
        ask_json["summary"]
            .as_str()
            .is_some_and(|s| s.contains("Click")),
        "plain-language summary present: {ask_json}"
    );
    {
        let mut session = bridge.session().lock().await;
        assert_eq!(
            session
                .attribute("#go", "data-spiral-clicked")
                .await
                .expect("attr"),
            None,
            "nothing executed before operator grant"
        );
    }

    // Presenting the reference without an operator grant
    // still executes nothing.
    let params = CallToolRequestParams::new("click").with_arguments(args(
        json!({"selector": "#go", "__spiral_approval_ref": reference.clone()}),
    ));
    let ungranted = tokio::time::timeout(Duration::from_secs(15), peer.call_tool(params.clone()))
        .await
        .expect("ungranted within timeout")
        .expect("ungranted call");
    assert_eq!(ungranted.is_error, Some(true));
    assert!(
        result_text(&ungranted).contains("approval_required"),
        "still gated: {}",
        result_text(&ungranted)
    );

    // Operator grant (browser process), then the same call
    // executes exactly once.
    assert!(
        bridge.operator_grant(&reference),
        "operator grant releases ref"
    );
    let granted = tokio::time::timeout(Duration::from_secs(15), peer.call_tool(params))
        .await
        .expect("granted within timeout")
        .expect("granted call");
    assert_ne!(
        granted.is_error,
        Some(true),
        "granted click: {}",
        result_text(&granted)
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

    // Tool pivot (PR #85 review blocker 1): a reference
    // granted for click must not execute submit_form.
    let click2 = call("click", json!({"selector": "#go"}))
        .await
        .expect("second click ask");
    let ask2: Value = serde_json::from_str(&result_text(&click2)).expect("ask2 JSON");
    let reference2 = ask2["approval_ref"].as_str().expect("ref2").to_string();
    assert!(bridge.operator_grant(&reference2), "grant ref2");
    let pivot = call(
        "submit_form",
        json!({"selector": "#login", "__spiral_approval_ref": reference2.clone()}),
    )
    .await
    .expect("pivot call");
    assert_eq!(pivot.is_error, Some(true));
    assert!(
        result_text(&pivot).contains("issued for"),
        "pivot refused naming issued tool: {}",
        result_text(&pivot)
    );
    let snap2 = call("snapshot", json!({}))
        .await
        .expect("snapshot after pivot");
    assert!(
        result_text(&snap2).contains("Hello MCP"),
        "form was not submitted: {}",
        result_text(&snap2)
    );
    // Re-grant and the correct tool still executes.
    assert!(bridge.operator_grant(&reference2), "re-grant after pivot");
    let click2_done = call(
        "click",
        json!({"selector": "#go", "__spiral_approval_ref": reference2.clone()}),
    )
    .await
    .expect("correct retry");
    assert_ne!(
        click2_done.is_error,
        Some(true),
        "correct tool executes: {}",
        result_text(&click2_done)
    );

    // Approved-but-failed effect ledgers nothing (blocker 3):
    // type_text into a missing selector Asks, is granted,
    // consumes, then the effect fails — no ledger entry.
    let type_ask = call("type_text", json!({"selector": "#missing", "text": "x"}))
        .await
        .expect("type ask");
    let ask3: Value = serde_json::from_str(&result_text(&type_ask)).expect("ask3 JSON");
    let reference3 = ask3["approval_ref"].as_str().expect("ref3").to_string();
    assert!(bridge.operator_grant(&reference3), "grant ref3");
    let type_done = call(
        "type_text",
        json!({"selector": "#missing", "text": "x", "__spiral_approval_ref": reference3.clone()}),
    )
    .await
    .expect("type retry");
    assert_eq!(type_done.is_error, Some(true));
    assert!(
        result_text(&type_done).contains("matched no element"),
        "effect failure surfaced: {}",
        result_text(&type_done)
    );

    // Unknown tool: protocol error (fail-closed, no gate call).
    let unknown = call("evaluate_script", json!({})).await;
    assert!(unknown.is_err(), "unknown tool is a protocol error");

    // Schema-invalid click (missing selector): gate Deny as a
    // caller-visible tool error.
    let invalid = call("click", json!({})).await.expect("invalid call");
    assert_eq!(invalid.is_error, Some(true));
    assert!(
        result_text(&invalid).contains("denied by policy"),
        "schema deny visible: {}",
        result_text(&invalid)
    );

    // send_message (Egress, Unverified+Act → Ask).
    let send = call("send_message", json!({"text": "hello there"}))
        .await
        .expect("send ask");
    assert_eq!(send.is_error, Some(true));
    assert!(result_text(&send).contains("approval_required"));

    client.cancel().await.expect("client cancel");
    server.abort();
    fixture.abort();

    // Ledger: digests only — the selector/payload text never
    // lands in the file, and the chain verifies.
    let ledger_text = std::fs::read_to_string(dir.join("ledger.jsonl")).expect("read ledger");
    assert!(
        !ledger_text.contains("#go"),
        "ledger is digest-only: {ledger_text}"
    );
    assert!(
        !ledger_text.contains("hello there"),
        "ledger is digest-only"
    );
    // navigate + two snapshots record_allowed, two approved
    // clicks ledgered after their effects ran; the pivot
    // attempt and the failed approved type_text ledger
    // nothing: five digest-only entries.
    assert_eq!(runtime.ledger().verify().expect("verify"), 5);
    let _ = std::fs::remove_dir_all(&dir);
}
