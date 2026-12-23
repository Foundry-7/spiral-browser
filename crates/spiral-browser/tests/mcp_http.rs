//! Provenance (ADR-0009): end-to-end MCP Streamable HTTP tests
//! (M2-29; bearer token M3-20, ADR 0036). Raw JSON-RPC over
//! loopback HTTP against the real rmcp transport; hermetic
//! (fixture page server + MCP server both on loopback
//! ephemeral ports). Authenticated requests carry the
//! per-launch token returned by `serve_http_loopback` as
//! `Authorization: Bearer <token>`, exactly as an operator's
//! MCP client would.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use spiral_agent::AgentMode;
use spiral_browser::mcp::{located_renderer_program, AgentPageSession, AgentRendererConfig};
use spiral_browser::{AgentRuntime, HttpListenConfig, McpBridge};
use spiral_net::EgressPolicy;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const PAGE_HTML: &str = "<html><body><h1>Hello HTTP MCP</h1>\
<form id=\"login\" action=\"/submit\" method=\"get\">\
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
                let _ = read;
                let body = PAGE_HTML;
                let response = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: text/html\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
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
            .join(format!("spiral-agent-http-{}-{port}", std::process::id())),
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

/// Extract the JSON-RPC message from an SSE or plain-JSON body.
/// Empty bodies (accepted notifications) parse as Null.
fn parse_rpc_body(text: &str) -> Value {
    if text.trim().is_empty() {
        return Value::Null;
    }
    for line in text.lines().rev() {
        if let Some(data) = line.strip_prefix("data:") {
            if let Ok(value) = serde_json::from_str(data.trim()) {
                return value;
            }
        }
    }
    serde_json::from_str(text).unwrap_or(Value::Null)
}

struct RpcClient {
    http: reqwest::Client,
    url: String,
    session_id: Option<String>,
    /// Per-launch bearer token from `serve_http_loopback`;
    /// presented on every request when set, exactly as an
    /// operator-configured MCP client would present it.
    token: Option<String>,
}

impl RpcClient {
    async fn post(&self, body: Value) -> (u16, Value) {
        let mut request = self
            .http
            .post(&self.url)
            .header("accept", "application/json, text/event-stream")
            .header("content-type", "application/json")
            .json(&body);
        if let Some(token) = &self.token {
            request = request.header("authorization", format!("Bearer {token}"));
        }
        if let Some(session) = &self.session_id {
            request = request.header("mcp-session-id", session);
        }
        let response = tokio::time::timeout(Duration::from_secs(15), request.send())
            .await
            .expect("rpc within timeout")
            .expect("rpc send");
        let status = response.status().as_u16();
        let text = response.text().await.unwrap_or_default();
        (status, parse_rpc_body(&text))
    }

    async fn post_with_headers(&self, body: Value, headers: Vec<(&str, String)>) -> (u16, Value) {
        let mut request = self
            .http
            .post(&self.url)
            .header("accept", "application/json, text/event-stream")
            .header("content-type", "application/json")
            .json(&body);
        if let Some(token) = &self.token {
            request = request.header("authorization", format!("Bearer {token}"));
        }
        for (name, value) in headers {
            request = request.header(name, value);
        }
        let response = tokio::time::timeout(Duration::from_secs(15), request.send())
            .await
            .expect("rpc within timeout")
            .expect("rpc send");
        let status = response.status().as_u16();
        let text = response.text().await.unwrap_or_default();
        let parsed = serde_json::from_str(&text).unwrap_or(Value::Null);
        (status, parsed)
    }
}

fn tool_text(result: &Value) -> String {
    result["content"]
        .as_array()
        .map(|blocks| {
            blocks
                .iter()
                .filter_map(|block| block["text"].as_str().map(str::to_string))
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_http_end_to_end_gate_flow() {
    let (fixture_port, fixture) = spawn_fixture_server().await;
    let dir: PathBuf =
        std::env::temp_dir().join(format!("spiral-mcp-http-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    let runtime = Arc::new(AgentRuntime::open(dir.join("ledger.jsonl")).expect("runtime"));
    // The fixture origin is operator-enrolled: page-derived
    // trust on it is Trusted, so the click Ask flow below runs
    // at the enrolled tier (M3-20).
    let bridge = McpBridge::new(
        runtime.clone(),
        loopback_session(fixture_port),
        vec![format!("http://127.0.0.1:{fixture_port}")],
        AgentMode::Act,
    );

    // Non-loopback binds are refused before anything listens.
    let refused = bridge
        .serve_http_loopback(HttpListenConfig {
            bind: "0.0.0.0:0".parse().expect("addr"),
        })
        .await;
    assert!(
        matches!(
            refused,
            Err(spiral_browser::McpSessionError::InvalidConfig(_))
        ),
        "non-loopback bind refused: {refused:?}"
    );

    let (addr, token, server_handle) = bridge
        .serve_http_loopback(HttpListenConfig::loopback(0))
        .await
        .expect("bind http loopback");
    let base = format!("http://{addr}");
    let mut rpc = RpcClient {
        http: reqwest::Client::new(),
        url: format!("{base}/mcp"),
        session_id: None,
        token: Some(token.clone()),
    };

    // Wrong Origin and wrong Host are refused before MCP.
    let init_body = json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": {
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": {"name": "spiral-test", "version": "0"}
        }
    });
    let (status, _) = rpc
        .post_with_headers(
            init_body.clone(),
            vec![("origin", "https://evil.example".to_string())],
        )
        .await;
    assert_eq!(status, 403, "evil Origin refused");
    let (status, _) = rpc
        .post_with_headers(
            init_body.clone(),
            vec![("host", format!("evil.example:{}", addr.port()))],
        )
        .await;
    assert_eq!(status, 403, "evil Host refused");

    // Initialize (capturing the session id), then notify.
    let init_resp = rpc
        .http
        .post(&rpc.url)
        .header("accept", "application/json, text/event-stream")
        .header("content-type", "application/json")
        .header("authorization", format!("Bearer {token}"))
        .json(&init_body)
        .send()
        .await
        .expect("initialize send");
    assert_eq!(init_resp.status().as_u16(), 200, "initialize accepted");
    rpc.session_id = init_resp
        .headers()
        .get("mcp-session-id")
        .and_then(|value| value.to_str().ok())
        .map(str::to_string);
    assert!(rpc.session_id.is_some(), "session id issued");
    let init_text = init_resp.text().await.unwrap_or_default();
    let init_json = parse_rpc_body(&init_text);
    assert!(
        init_json["result"].is_object(),
        "initialize result: {init_json}"
    );

    let (status, _) = rpc
        .post(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))
        .await;
    assert!(status < 400, "initialized notification accepted ({status})");

    // tools/list shows the registry surface.
    let (status, listed) = rpc
        .post(json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}}))
        .await;
    assert_eq!(status, 200);
    let mut names: Vec<String> = listed["result"]["tools"]
        .as_array()
        .expect("tools array")
        .iter()
        .filter_map(|tool| tool["name"].as_str().map(str::to_string))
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

    // navigate + snapshot over HTTP.
    let page_url = format!("http://127.0.0.1:{fixture_port}/page");
    let (_, nav) = rpc
        .post(json!({
            "jsonrpc": "2.0", "id": 3, "method": "tools/call",
            "params": {"name": "navigate", "arguments": {"url": page_url}}
        }))
        .await;
    assert_eq!(
        nav["result"]["isError"],
        Value::Bool(false),
        "navigate: {nav}"
    );
    let (_, snap) = rpc
        .post(json!({
            "jsonrpc": "2.0", "id": 4, "method": "tools/call",
            "params": {"name": "snapshot", "arguments": {}}
        }))
        .await;
    assert!(
        tool_text(&nav["result"]).contains("loaded")
            || tool_text(&snap["result"]).contains("Hello HTTP MCP"),
        "snapshot carries fixture text: {snap}"
    );

    // click Ask → operator grant → retry executes.
    let (_, click_ask) = rpc
        .post(json!({
            "jsonrpc": "2.0", "id": 5, "method": "tools/call",
            "params": {"name": "click", "arguments": {"selector": "#go"}}
        }))
        .await;
    let ask_text = tool_text(&click_ask["result"]);
    assert!(
        ask_text.contains("approval_required"),
        "ask over http: {ask_text}"
    );
    let ask_json: Value = serde_json::from_str(&ask_text).expect("ask JSON");
    let reference = ask_json["approval_ref"].as_str().expect("ref").to_string();
    assert!(bridge.operator_grant(&reference), "operator grant");
    let (_, clicked) = rpc
        .post(json!({
            "jsonrpc": "2.0", "id": 6, "method": "tools/call",
            "params": {"name": "click", "arguments": {"selector": "#go", "__spiral_approval_ref": reference}}
        }))
        .await;
    assert_eq!(
        clicked["result"]["isError"],
        Value::Bool(false),
        "executed: {clicked}"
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

    // Unknown tool over HTTP: JSON-RPC error, nothing executed.
    let (_, unknown) = rpc
        .post(json!({
            "jsonrpc": "2.0", "id": 7, "method": "tools/call",
            "params": {"name": "evaluate_script", "arguments": {}}
        }))
        .await;
    assert!(
        unknown.get("error").is_some(),
        "unknown tool is a JSON-RPC error: {unknown}"
    );

    server_handle.abort();
    fixture.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

/// The loopback HTTP transport is client-authenticated
/// (M3-20, ADR 0036): no token and a wrong token are refused
/// with 401 before any MCP handling (no session is opened),
/// the right token opens a session, and no refusal body ever
/// carries the minted token.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn http_requires_bearer_token() {
    let (fixture_port, fixture) = spawn_fixture_server().await;
    let dir: PathBuf =
        std::env::temp_dir().join(format!("spiral-mcp-http-token-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    let runtime = Arc::new(AgentRuntime::open(dir.join("ledger.jsonl")).expect("runtime"));
    let bridge = McpBridge::new(
        runtime,
        loopback_session(fixture_port),
        vec![format!("http://127.0.0.1:{fixture_port}")],
        AgentMode::Act,
    );
    let (addr, token, server_handle) = bridge
        .serve_http_loopback(HttpListenConfig::loopback(0))
        .await
        .expect("bind http loopback");
    // Per-launch shape: 256 bits as 64 lowercase hex chars.
    assert_eq!(token.len(), 64, "bearer token hex length");
    assert!(
        token
            .chars()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()),
        "bearer token is lowercase hex"
    );

    let url = format!("http://{addr}/mcp");
    let client = reqwest::Client::new();
    let init_body = json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": {
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": {"name": "spiral-test", "version": "0"}
        }
    });
    let send_init = |authorization: Option<String>| {
        let client = client.clone();
        let url = url.clone();
        let init_body = init_body.clone();
        async move {
            let mut request = client
                .post(&url)
                .header("accept", "application/json, text/event-stream")
                .header("content-type", "application/json");
            if let Some(authorization) = authorization {
                request = request.header("authorization", authorization);
            }
            tokio::time::timeout(Duration::from_secs(15), request.json(&init_body).send())
                .await
                .expect("initialize within timeout")
                .expect("initialize send")
        }
    };

    // No token: 401 before any MCP handling — no session id is
    // issued — and the refusal never carries the real token.
    let refused = send_init(None).await;
    assert_eq!(refused.status().as_u16(), 401, "missing token refused");
    assert!(
        refused.headers().get("mcp-session-id").is_none(),
        "no session opened without a token"
    );
    let refused_text = refused.text().await.unwrap_or_default();
    assert!(
        !refused_text.contains(&token),
        "refusal must not echo the token: {refused_text}"
    );

    // Wrong token (last hex digit flipped, so it differs from
    // the minted token in exactly one character): still 401.
    let last = token.chars().last().expect("token non-empty");
    let replacement = if last == '0' { '1' } else { '0' };
    let wrong_token = format!("{}{replacement}", &token[..token.len() - 1]);
    assert_ne!(wrong_token, token);
    let refused = send_init(Some(format!("Bearer {wrong_token}"))).await;
    assert_eq!(refused.status().as_u16(), 401, "wrong token refused");
    assert!(refused.headers().get("mcp-session-id").is_none());
    let refused_text = refused.text().await.unwrap_or_default();
    assert!(!refused_text.contains(&token), "{refused_text}");
    assert!(!refused_text.contains(&wrong_token), "{refused_text}");

    // A different scheme presenting the right token is not a
    // bearer credential: still 401 before MCP handling.
    let refused = send_init(Some(format!("Basic {token}"))).await;
    assert_eq!(refused.status().as_u16(), 401, "non-bearer scheme refused");
    assert!(refused.headers().get("mcp-session-id").is_none());
    let _ = refused.text().await;

    // Right token: the session opens and initialize answers.
    let accepted = send_init(Some(format!("Bearer {token}"))).await;
    assert_eq!(accepted.status().as_u16(), 200, "right token accepted");
    assert!(
        accepted.headers().get("mcp-session-id").is_some(),
        "session opens with the right token"
    );
    let accepted_text = accepted.text().await.unwrap_or_default();
    let accepted_json = parse_rpc_body(&accepted_text);
    assert!(
        accepted_json["result"].is_object(),
        "initialize result: {accepted_json}"
    );
    assert!(
        !accepted_text.contains(&token),
        "success responses must not echo the token"
    );

    server_handle.abort();
    fixture.abort();
    let _ = std::fs::remove_dir_all(&dir);
}
