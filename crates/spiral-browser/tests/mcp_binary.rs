//! M3-61: the browser starts the agent (MCP) server from explicit
//! options, asks the person at the browser for approvals, says in
//! the window while it runs, and stops it with one action.
//! Hermetic: loopback fixture pages and loopback MCP transport only.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use spiral_agent::AgentMode;
use spiral_browser::mcp::{
    AgentRendererConfig, GatedCallOutcome, McpServerConfig, McpTransport, RunningMcpServer,
};
use spiral_browser::{fixture_by_name, ShellApp, WindowConfig};
use spiral_net::EgressPolicy;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{ChildStdin, ChildStdout};

const PAGE_HTML: &str = "<html><head><title>Fixture</title></head><body>\
<h1>Hello MCP</h1>\
<form id=\"login\" action=\"/submit\" method=\"get\">\
<input id=\"q\" name=\"q\" value=\"seed\">\
<button id=\"go\" type=\"submit\">Go</button></form></body></html>";

fn binary() -> &'static str {
    env!("CARGO_BIN_EXE_spiral-browser")
}

fn renderer_binary() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_spiral-renderer"))
}

fn temp_dir(name: &str) -> PathBuf {
    let dir =
        std::env::temp_dir().join(format!("spiral-m361-binary-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    dir
}

fn block_on<F: std::future::Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("test runtime")
        .block_on(future)
}

fn start_fixture_server() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind fixture");
    let port = listener.local_addr().expect("addr").port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else {
                break;
            };
            std::thread::spawn(move || {
                let mut buf = [0u8; 8192];
                let read = stream.read(&mut buf).unwrap_or(0);
                let request = String::from_utf8_lossy(&buf[..read]);
                let body = if request.contains("/submit") {
                    "<html><body><p>submitted</p></body></html>"
                } else {
                    PAGE_HTML
                };
                let response = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: text/html\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(response.as_bytes());
            });
        }
    });
    port
}

fn short_runtime_dir() -> PathBuf {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    std::env::temp_dir().join(format!("sp{}-{seq}", std::process::id()))
}

fn loopback_renderer(port: u16, _dir: &Path) -> AgentRendererConfig {
    AgentRendererConfig {
        program: renderer_binary(),
        runtime_dir: short_runtime_dir(),
        profile_dir: None,
        broker_egress: Some(
            EgressPolicy::confined()
                .with_allowed_hosts(["127.0.0.1"])
                .with_allowed_ports([port])
                .with_loopback_allowed(true),
        ),
        cookie_store: None,
    }
}

fn shell_with_mcp(
    port: u16,
    trusted: Vec<String>,
    operator_available: bool,
    name: &str,
) -> (ShellApp, PathBuf) {
    let dir = temp_dir(name);
    let config = WindowConfig {
        ephemeral: true,
        mcp: Some(McpServerConfig {
            transport: McpTransport::LoopbackHttp { port: 0 },
            mode: AgentMode::Act,
            trusted_origins: trusted,
            ledger_path: dir.join("ledger.jsonl"),
            renderer: loopback_renderer(port, &dir),
            operator_available,
            remove_ledger_on_stop: true,
        }),
        ..WindowConfig::default()
    };
    let app = ShellApp::new(config, fixture_by_name("alpha").expect("alpha fixture"))
        .expect("shell app with MCP");
    (app, dir)
}

async fn send_line(stdin: &mut ChildStdin, message: Value) {
    let mut line = message.to_string();
    line.push('\n');
    stdin
        .write_all(line.as_bytes())
        .await
        .expect("write stdio request");
    stdin.flush().await.expect("flush stdio request");
}

async fn read_message(stdout: &mut tokio::io::Lines<BufReader<ChildStdout>>) -> Value {
    let line = tokio::time::timeout(Duration::from_secs(15), stdout.next_line())
        .await
        .expect("MCP response within timeout")
        .expect("read MCP stdout")
        .expect("MCP stdout still open");
    serde_json::from_str(&line).expect("JSON-RPC line")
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

#[test]
fn mcp_is_off_by_default_and_options_are_exclusive() {
    let output = std::process::Command::new(binary())
        .arg("--agent-settings")
        .output()
        .expect("run binary");
    assert!(output.status.success(), "agent-settings exits cleanly");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stdout.contains("agent settings"), "{stdout}");
    assert!(!stdout.contains("spiral MCP HTTP listening"));
    assert!(!stderr.contains("spiral MCP HTTP listening"));
    assert!(!stdout.contains("MCP server running"));

    let clash = std::process::Command::new(binary())
        .args(["--mcp-stdio", "--mcp-http", "0"])
        .output()
        .expect("run binary");
    assert!(
        !clash.status.success(),
        "both transports together are refused"
    );
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&clash.stdout),
        String::from_utf8_lossy(&clash.stderr)
    );
    assert!(combined.contains("cannot be combined"), "{combined}");
}

#[tokio::test]
async fn binary_starts_stdio_mcp_server_and_drives_a_client() {
    let dir = temp_dir("stdio");
    let mut child = tokio::process::Command::new(binary())
        .args([
            "--mcp-stdio",
            "--history-dir",
            dir.to_str().expect("utf-8 temp dir"),
        ])
        .env("SPIRAL_RENDERER_PATH", renderer_binary())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("start spiral-browser --mcp-stdio");
    let mut stdin = child.stdin.take().expect("child stdin");
    let mut stdout = BufReader::new(child.stdout.take().expect("child stdout")).lines();

    send_line(
        &mut stdin,
        json!({
            "jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": {
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": {"name": "spiral-m361", "version": "0"}
            }
        }),
    )
    .await;
    let init = read_message(&mut stdout).await;
    assert_eq!(init["id"], json!(1));
    assert!(init["result"].is_object(), "initialize result: {init}");

    send_line(
        &mut stdin,
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
    )
    .await;

    send_line(
        &mut stdin,
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}}),
    )
    .await;
    let listed = read_message(&mut stdout).await;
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

    // A read with no page is a tool error through the real binary.
    send_line(
        &mut stdin,
        json!({
            "jsonrpc": "2.0", "id": 3, "method": "tools/call",
            "params": {"name": "snapshot", "arguments": {}}
        }),
    )
    .await;
    let snapshot = read_message(&mut stdout).await;
    assert_eq!(snapshot["result"]["isError"], json!(true));
    assert!(
        tool_text(&snapshot["result"]).contains("no page is loaded"),
        "{snapshot}"
    );

    // Effectful calls on an unenrolled page fail closed at the gate.
    send_line(
        &mut stdin,
        json!({
            "jsonrpc": "2.0", "id": 4, "method": "tools/call",
            "params": {"name": "click", "arguments": {"selector": "#go"}}
        }),
    )
    .await;
    let click = read_message(&mut stdout).await;
    assert_eq!(click["result"]["isError"], json!(true));
    assert!(
        tool_text(&click["result"]).contains("denied by policy"),
        "{click}"
    );

    drop(stdin);
    let status = tokio::time::timeout(Duration::from_secs(15), child.wait())
        .await
        .expect("stdio server exits on EOF")
        .expect("wait child");
    assert!(status.success(), "clean stdio exit: {status}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn binary_starts_loopback_http_with_per_launch_token() {
    let dir = temp_dir("http");
    let mut child = tokio::process::Command::new(binary())
        .args([
            "--mcp-http",
            "0",
            "--history-dir",
            dir.to_str().expect("utf-8 temp dir"),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start spiral-browser --mcp-http");
    let mut stderr = BufReader::new(child.stderr.take().expect("child stderr")).lines();
    let (addr, token) = loop {
        let line = tokio::time::timeout(Duration::from_secs(15), stderr.next_line())
            .await
            .expect("listener line within timeout")
            .expect("read stderr")
            .expect("stderr open");
        if let Some(rest) = line.strip_prefix("spiral MCP HTTP listening on ") {
            let addr = rest
                .split_whitespace()
                .next()
                .expect("bound address")
                .to_string();
            let token = rest
                .split_once("per-launch bearer token: ")
                .map(|(_, token)| token.trim().to_string())
                .expect("token printed once");
            break (addr, token);
        }
    };
    assert!(addr.starts_with("127.0.0.1:"), "loopback bind: {addr}");
    assert_eq!(token.len(), 64, "256-bit hex token");

    let client = reqwest::Client::new();
    let url = format!("http://{addr}/mcp");
    let init = json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": {
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": {"name": "spiral-m361", "version": "0"}
        }
    });
    let unauthorised = tokio::time::timeout(
        Duration::from_secs(15),
        client
            .post(&url)
            .header("accept", "application/json, text/event-stream")
            .header("content-type", "application/json")
            .json(&init)
            .send(),
    )
    .await
    .expect("authless request within timeout")
    .expect("authless send");
    assert_eq!(unauthorised.status().as_u16(), 401, "token required");

    let authorised = tokio::time::timeout(
        Duration::from_secs(15),
        client
            .post(&url)
            .header("accept", "application/json, text/event-stream")
            .header("content-type", "application/json")
            .header("authorization", format!("Bearer {token}"))
            .json(&init)
            .send(),
    )
    .await
    .expect("authorised request within timeout")
    .expect("authorised send");
    assert_eq!(authorised.status().as_u16(), 200, "valid token accepted");
    let text = authorised.text().await.unwrap_or_default();
    let mut parsed = Value::Null;
    for line in text.lines().rev() {
        if let Some(data) = line.strip_prefix("data:") {
            if let Ok(value) = serde_json::from_str(data.trim()) {
                parsed = value;
                break;
            }
        }
    }
    if parsed.is_null() {
        parsed = serde_json::from_str(&text).unwrap_or(Value::Null);
    }
    assert!(parsed["result"].is_object(), "initialize result: {parsed}");

    child.start_kill().expect("kill HTTP server");
    let _ = tokio::time::timeout(Duration::from_secs(10), child.wait()).await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn approval_prompt_asks_the_person_and_grant_executes() {
    let port = start_fixture_server();
    let origin = format!("http://127.0.0.1:{port}");
    let (mut app, dir) = shell_with_mcp(port, vec![origin.clone()], true, "grant");
    let bridge = app.mcp_bridge().expect("running bridge");
    let nav = block_on(bridge.call_tool_gated(
        "navigate",
        json!({"url": format!("{origin}/page")}),
        None,
    ));
    assert!(
        matches!(nav, GatedCallOutcome::Executed(_)),
        "navigate executes: {nav:?}"
    );
    let ask = block_on(bridge.call_tool_gated("click", json!({"selector": "#go"}), None));
    let reference = match ask {
        GatedCallOutcome::ApprovalRequired { reference, .. } => reference,
        other => panic!("expected approval Ask, got {other:?}"),
    };
    let start = Instant::now();
    assert!(app.service_mcp(start));
    let shown = app.approval_prompt().expect("prompt on screen");
    assert_eq!(shown.tool, "click");
    assert_eq!(shown.parameters, json!({"selector": "#go"}));
    assert_eq!(shown.reference, reference);
    assert!(
        block_on(async {
            let mut session = bridge.session().lock().await;
            session
                .attribute("#go", "data-spiral-clicked")
                .await
                .expect("attribute")
        })
        .is_none(),
        "nothing executes before the person allows"
    );

    // Too early: swallowed, still pending.
    assert!(app.answer_approval(true, start + Duration::from_millis(100)));
    assert!(
        app.approval_prompt().is_some(),
        "too early is not an answer"
    );

    assert!(app.answer_approval(true, start + Duration::from_secs(1)));
    assert!(app.approval_prompt().is_none());
    app.service_mcp(start + Duration::from_secs(2));
    assert!(app.approval_prompt().is_none());

    let granted =
        block_on(bridge.call_tool_gated("click", json!({"selector": "#go"}), Some(reference)));
    assert!(
        matches!(granted, GatedCallOutcome::Executed(_)),
        "operator grant releases the action: {granted:?}"
    );
    assert_eq!(
        block_on(async {
            let mut session = bridge.session().lock().await;
            session
                .attribute("#go", "data-spiral-clicked")
                .await
                .expect("attribute")
        }),
        Some("true".to_string())
    );
    app.stop_mcp_server();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn approval_prompt_block_refuses_the_action() {
    let port = start_fixture_server();
    let origin = format!("http://127.0.0.1:{port}");
    let (mut app, dir) = shell_with_mcp(port, vec![origin.clone()], true, "block");
    let bridge = app.mcp_bridge().expect("running bridge");
    let nav = block_on(bridge.call_tool_gated(
        "navigate",
        json!({"url": format!("{origin}/page")}),
        None,
    ));
    assert!(matches!(nav, GatedCallOutcome::Executed(_)), "{nav:?}");
    let ask = block_on(bridge.call_tool_gated(
        "type_text",
        json!({"selector": "#q", "text": "blocked"}),
        None,
    ));
    let reference = match ask {
        GatedCallOutcome::ApprovalRequired { reference, .. } => reference,
        other => panic!("expected approval Ask, got {other:?}"),
    };
    let start = Instant::now();
    app.service_mcp(start);
    assert!(app.approval_prompt().is_some());
    assert!(app.answer_approval(false, start + Duration::from_secs(1)));
    assert!(app.approval_prompt().is_none());
    let refused = block_on(bridge.call_tool_gated(
        "type_text",
        json!({"selector": "#q", "text": "blocked"}),
        Some(reference),
    ));
    assert!(
        matches!(refused, GatedCallOutcome::Denied(ref text) if text.contains("operator refused")),
        "blocked action stays refused: {refused:?}"
    );
    app.stop_mcp_server();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn headless_server_refuses_asks_with_nobody_to_ask() {
    let port = start_fixture_server();
    let origin = format!("http://127.0.0.1:{port}");
    let dir = temp_dir("headless");
    let mut server = RunningMcpServer::start(McpServerConfig {
        transport: McpTransport::LoopbackHttp { port: 0 },
        mode: AgentMode::Act,
        trusted_origins: vec![origin.clone()],
        ledger_path: dir.join("ledger.jsonl"),
        renderer: loopback_renderer(port, &dir),
        operator_available: false,
        remove_ledger_on_stop: true,
    })
    .expect("headless MCP server");
    let bridge = server.bridge().expect("bridge");
    let nav = block_on(bridge.call_tool_gated(
        "navigate",
        json!({"url": format!("{origin}/page")}),
        None,
    ));
    assert!(matches!(nav, GatedCallOutcome::Executed(_)), "{nav:?}");
    let click = block_on(bridge.call_tool_gated("click", json!({"selector": "#go"}), None));
    assert!(
        matches!(click, GatedCallOutcome::Denied(ref text) if text.contains("no operator is available")),
        "asks fail closed with nobody to ask: {click:?}"
    );
    assert_eq!(bridge.pending_count(), 0);
    assert!(bridge.pending_approval().is_none());
    server.stop();
    assert!(
        !dir.join("ledger.jsonl").exists(),
        "temporary ledger removed"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn window_says_the_server_is_running_and_one_action_stops_it() {
    let port = start_fixture_server();
    let origin = format!("http://127.0.0.1:{port}");
    let (mut app, dir) = shell_with_mcp(port, vec![origin], true, "status");
    let status = app.mcp_server_status().expect("window says so");
    assert!(status.contains("MCP server running"), "{status}");
    assert!(status.contains("http://127.0.0.1:"), "{status}");
    assert!(app.mcp_server_running());
    assert!(
        app.status_strip_pixels().is_some(),
        "status strip appears on a trusted page while the server runs"
    );
    let (_, height, _) = app.viewport_size();
    app.click_at(290.0, height - 10.0);
    assert!(!app.mcp_server_running(), "Stop MCP stops the server");
    assert_eq!(app.mcp_server_status(), None);
    assert!(
        app.status_strip_pixels().is_none(),
        "status strip disappears once the server stops"
    );
    assert!(!app.stop_mcp_server(), "stopping twice is a no-op");
    let _ = std::fs::remove_dir_all(&dir);
}
