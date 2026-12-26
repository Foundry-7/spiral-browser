//! End-to-end WebDriver BiDi subset test (M3-05, ADR 0048):
//! a raw WebSocket BiDi client over loopback drives the
//! renderer-backed page session and the enforcement gate
//! through `BidiServer` — navigate, snapshot and click on
//! an operator-enrolled origin (Ask → operator grant, in
//! the browser process only → executed retry), then the
//! same mutating commands denied on an unenrolled origin
//! with nothing executed. Hermetic: loopback fixture
//! servers on ephemeral ports (distinct ports are distinct
//! origins); the token/host/origin refusals run before any
//! upgrade, exactly as a local stranger would meet them.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use spiral_agent::AgentMode;
use spiral_browser::bidi::BidiServer;
use spiral_browser::mcp::{located_renderer_program, AgentPageSession, AgentRendererConfig};
use spiral_browser::{AgentRuntime, HttpListenConfig, McpBridge, McpSessionError};
use spiral_net::EgressPolicy;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const PAGE_HTML: &str = "<html><head><title>BiDi Fixture</title></head><body>\
    <h1>Hello BiDi</h1>\
    <form id=\"login\" action=\"/submit\" method=\"get\">\
    <input id=\"q\" name=\"q\" value=\"\">\
    <button id=\"go\" type=\"submit\">Go</button></form></body></html>";

/// The RFC 6455 example key, reused as the test client's
/// fixed handshake key (the server validates its shape,
/// not its novelty — freshness is the client's job).
const TEST_WS_KEY: &str = "dGhlIHNhbXBsZSBub25jZQ==";
const CALL_TIMEOUT: Duration = Duration::from_secs(30);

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
                let _ = socket.read(&mut buf).await;
                let response = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: text/html\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                    PAGE_HTML.len(),
                    PAGE_HTML
                );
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
            .join(format!("spiral-bidi-shell-{}-{seq}", std::process::id())),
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

/// One upgrade attempt's outcome: HTTP status code plus
/// everything read so far (head, and the refusal body when
/// the server sent one before closing).
struct HandshakeOutcome {
    status: u16,
    text: String,
}

/// Send one upgrade request and read the response head
/// (and any refusal body that arrives with it). `token`
/// is the raw `Authorization` value to present, when any.
async fn handshake(
    addr: SocketAddr,
    token: Option<&str>,
    host_override: Option<&str>,
    origin_override: Option<&str>,
) -> (TcpStream, HandshakeOutcome) {
    let mut stream = TcpStream::connect(addr).await.expect("connect bidi");
    let host = host_override.unwrap_or(&addr.to_string()).to_string();
    let mut request = format!(
        "GET /session HTTP/1.1\r\n\
         host: {host}\r\n\
         upgrade: websocket\r\n\
         connection: Upgrade\r\n\
         sec-websocket-key: {TEST_WS_KEY}\r\n\
         sec-websocket-version: 13\r\n"
    );
    if let Some(token) = token {
        request.push_str(&format!("authorization: {token}\r\n"));
    }
    if let Some(origin) = origin_override {
        request.push_str(&format!("origin: {origin}\r\n"));
    }
    request.push_str("\r\n");
    stream
        .write_all(request.as_bytes())
        .await
        .expect("write handshake");
    let mut received: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 1024];
    let read = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let n = stream.read(&mut chunk).await.expect("handshake read");
            if n == 0 {
                break;
            }
            received.extend_from_slice(&chunk[..n]);
            if received.windows(4).any(|w| w == b"\r\n\r\n") {
                break;
            }
        }
    })
    .await;
    assert!(read.is_ok(), "handshake within timeout");
    let text = String::from_utf8_lossy(&received).into_owned();
    let status: u16 = text
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse().ok())
        .expect("status code in response head");
    (stream, HandshakeOutcome { status, text })
}

/// Write one masked client text frame (the only frame
/// kind this client sends besides close).
async fn send_client_text(stream: &mut TcpStream, text: &str) {
    let payload = text.as_bytes();
    let mask = [0x12u8, 0x34, 0x56, 0x78];
    let mut frame = vec![0x81u8];
    if payload.len() < 126 {
        frame.push(0x80 | payload.len() as u8);
    } else if payload.len() <= u16::MAX as usize {
        frame.push(0x80 | 126);
        frame.extend_from_slice(&(payload.len() as u16).to_be_bytes());
    } else {
        frame.push(0x80 | 127);
        frame.extend_from_slice(&(payload.len() as u64).to_be_bytes());
    }
    frame.extend_from_slice(&mask);
    frame.extend(payload.iter().zip(mask.iter().cycle()).map(|(b, m)| b ^ m));
    stream.write_all(&frame).await.expect("write frame");
    stream.flush().await.expect("flush frame");
}

/// Read one complete server text message (unmasked frames;
/// fragmentation reassembled; anything else is a test
/// failure with the opcode named).
async fn recv_server_text(stream: &mut TcpStream) -> String {
    let mut assembled: Vec<u8> = Vec::new();
    loop {
        let mut head = [0u8; 2];
        stream.read_exact(&mut head).await.expect("frame head");
        assert!(head[1] & 0x80 == 0, "server frames must be unmasked");
        let fin = head[0] & 0x80 != 0;
        let opcode = head[0] & 0x0f;
        let len7 = head[1] & 0x7f;
        let len: usize = match len7 {
            126 => {
                let mut ext = [0u8; 2];
                stream.read_exact(&mut ext).await.expect("ext len");
                u16::from_be_bytes(ext) as usize
            }
            127 => {
                let mut ext = [0u8; 8];
                stream.read_exact(&mut ext).await.expect("ext len");
                u64::from_be_bytes(ext) as usize
            }
            n => n as usize,
        };
        let mut payload = vec![0u8; len];
        stream.read_exact(&mut payload).await.expect("payload");
        match opcode {
            0x1 | 0x0 => {
                assembled.extend_from_slice(&payload);
                if fin {
                    return String::from_utf8(assembled).expect("utf8 text");
                }
            }
            _ => panic!("unexpected server frame opcode {opcode}"),
        }
    }
}

/// A minimal BiDi client over one upgraded connection.
struct BidiClient {
    stream: TcpStream,
    next_id: i64,
}

impl BidiClient {
    async fn call(&mut self, method: &str, params: Value) -> Value {
        self.next_id += 1;
        let id = self.next_id;
        let request = json!({"id": id, "method": method, "params": params});
        send_client_text(&mut self.stream, &request.to_string()).await;
        let text = tokio::time::timeout(CALL_TIMEOUT, recv_server_text(&mut self.stream))
            .await
            .expect("bidi call within timeout");
        let response: Value = serde_json::from_str(&text).expect("response JSON");
        assert_eq!(
            response["id"],
            json!(id),
            "response id echoes request: {response}"
        );
        response
    }

    async fn call_raw(&mut self, text: &str) -> Value {
        send_client_text(&mut self.stream, text).await;
        let reply = tokio::time::timeout(CALL_TIMEOUT, recv_server_text(&mut self.stream))
            .await
            .expect("raw call within timeout");
        serde_json::from_str(&reply).expect("response JSON")
    }

    async fn close(mut self) {
        // Masked close frame (1000); the server echoes and
        // both sides end the connection.
        let mask = [0x12u8, 0x34, 0x56, 0x78];
        let mut frame = vec![0x88u8, 0x82];
        frame.extend_from_slice(&mask);
        frame.extend([0x03 ^ mask[0], 0xe8 ^ mask[1]]);
        let _ = self.stream.write_all(&frame).await;
    }
}

fn assert_error(response: &Value, code: &str) -> String {
    assert_eq!(
        response["type"],
        json!("error"),
        "error envelope: {response}"
    );
    assert_eq!(response["error"], json!(code), "error code: {response}");
    response["message"]
        .as_str()
        .unwrap_or_else(|| panic!("message string: {response}"))
        .to_string()
}

fn assert_success(response: &Value) -> &Value {
    assert_eq!(
        response["type"],
        json!("success"),
        "success envelope: {response}"
    );
    &response["result"]
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bidi_drives_the_shell_behind_the_gate() {
    let (port_a, fixture_a) = spawn_fixture_server().await;
    let (port_b, fixture_b) = spawn_fixture_server().await;
    let origin_a = format!("http://127.0.0.1:{port_a}");
    let origin_b = format!("http://127.0.0.1:{port_b}");

    let dir: PathBuf =
        std::env::temp_dir().join(format!("spiral-bidi-shell-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    let runtime = Arc::new(AgentRuntime::open(dir.join("ledger.jsonl")).expect("runtime"));
    // The operator enrols origin A only (the M3-20 posture
    // the bridge derives per call from the page).
    let bridge = McpBridge::new(
        runtime.clone(),
        loopback_session(&[port_a, port_b]),
        vec![origin_a.clone()],
        AgentMode::Act,
    );
    let server = BidiServer::new(bridge.clone());

    // Non-loopback binds are refused before anything listens.
    let refused = server
        .serve_loopback(HttpListenConfig {
            bind: "0.0.0.0:0".parse().expect("addr"),
        })
        .await;
    assert!(
        matches!(refused, Err(McpSessionError::InvalidConfig(_))),
        "non-loopback bind refused: {refused:?}"
    );

    let (addr, token, server_handle) = server
        .serve_loopback(HttpListenConfig::loopback(0))
        .await
        .expect("bind bidi loopback");
    // Per-launch shape: 256 bits as 64 lowercase hex chars.
    assert_eq!(token.len(), 64, "bearer token hex length");
    assert!(
        token
            .chars()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()),
        "bearer token is lowercase hex"
    );

    // Handshake refusals: no token, wrong token, evil Host
    // and evil Origin are all refused before any upgrade,
    // and no refusal body carries the minted token.
    let (mut refused_stream, outcome) = handshake(addr, None, None, None).await;
    assert_eq!(outcome.status, 401, "missing token refused");
    assert!(
        !outcome.text.contains(&token),
        "refusal must not echo the token: {}",
        outcome.text
    );
    let _ = refused_stream.shutdown().await;

    let last = token.chars().last().expect("token non-empty");
    let replacement = if last == '0' { '1' } else { '0' };
    let wrong_token = format!("{}{replacement}", &token[..token.len() - 1]);
    let (mut refused_stream, outcome) =
        handshake(addr, Some(&format!("Bearer {wrong_token}")), None, None).await;
    assert_eq!(outcome.status, 401, "wrong token refused");
    let _ = refused_stream.shutdown().await;

    let evil_host = format!("evil.example:{}", addr.port());
    let (mut refused_stream, outcome) = handshake(
        addr,
        Some(&format!("Bearer {token}")),
        Some(&evil_host),
        None,
    )
    .await;
    assert_eq!(outcome.status, 403, "evil Host refused");
    let _ = refused_stream.shutdown().await;

    let (mut refused_stream, outcome) = handshake(
        addr,
        Some(&format!("Bearer {token}")),
        None,
        Some("https://evil.example"),
    )
    .await;
    assert_eq!(outcome.status, 403, "evil Origin refused");
    let _ = refused_stream.shutdown().await;

    // The real client: right token, bound host, no origin.
    let (stream, outcome) = handshake(addr, Some(&format!("Bearer {token}")), None, None).await;
    assert_eq!(outcome.status, 101, "upgrade accepted: {}", outcome.text);
    assert!(
        !outcome.text.contains(&token),
        "the token is never echoed back"
    );
    let mut client = BidiClient { stream, next_id: 0 };

    // A malformed (non-JSON) message is a named refusal,
    // not a dropped connection.
    let garbled = client.call_raw("this is not json").await;
    let message = assert_error(&garbled, "invalid argument");
    assert!(message.contains("not valid JSON"), "{message}");

    // session.status answers before any session exists.
    let status = client.call("session.status", json!({})).await;
    let result = assert_success(&status).clone();
    assert_eq!(result["ready"], json!(true));
    assert!(
        result["message"]
            .as_str()
            .is_some_and(|m| m.contains("no active")),
        "status before session.new: {result}"
    );

    // Session-scoped commands refuse outside a session.
    let navigate = client
        .call(
            "browsingContext.navigate",
            json!({"context": "anything", "url": format!("{origin_a}/page")}),
        )
        .await;
    assert_error(&navigate, "invalid session id");

    // session.new mints the session; a second one refuses.
    let created = client.call("session.new", json!({})).await;
    let result = assert_success(&created).clone();
    let session_id = result["sessionId"]
        .as_str()
        .expect("session id")
        .to_string();
    assert!(!session_id.is_empty());
    let again = client.call("session.new", json!({})).await;
    assert_error(&again, "session not created");

    // The single context, not yet navigated.
    let tree = client.call("browsingContext.getTree", json!({})).await;
    let result = assert_success(&tree).clone();
    let contexts = result["contexts"].as_array().expect("contexts array");
    assert_eq!(contexts.len(), 1, "exactly one context: {result}");
    assert_eq!(contexts[0]["url"], json!("about:blank"));
    assert_eq!(contexts[0]["children"], json!([]));
    let context = contexts[0]["context"]
        .as_str()
        .expect("context id")
        .to_string();

    // Navigate (enrolled A) and snapshot through BiDi.
    let page_a = format!("{origin_a}/page");
    let navigated = client
        .call(
            "browsingContext.navigate",
            json!({"context": context, "url": page_a, "wait": "complete"}),
        )
        .await;
    let result = assert_success(&navigated).clone();
    assert_eq!(result["url"], json!(page_a), "landed URL: {result}");
    assert!(
        result["navigation"].is_null(),
        "no navigation id in this subset: {result}"
    );

    let snapshot = client
        .call("browsingContext.snapshot", json!({"context": context}))
        .await;
    let result = assert_success(&snapshot).clone();
    assert!(
        result["text"]
            .as_str()
            .is_some_and(|text| text.contains("Hello BiDi")),
        "snapshot carries the renderer page text: {result}"
    );

    // Click on enrolled A: Ask, nothing executed; the
    // browser-process operator grant + retry executes.
    let click = client
        .call(
            "input.click",
            json!({"context": context, "selector": "#go"}),
        )
        .await;
    let ask_message = assert_error(&click, "unknown error");
    let ask: Value = serde_json::from_str(&ask_message).expect("ask JSON in the message");
    assert_eq!(ask["approval_required"], json!(true), "ask payload: {ask}");
    assert!(
        ask["summary"]
            .as_str()
            .is_some_and(|summary| summary.contains("Click")),
        "plain-language summary present: {ask}"
    );
    let reference = ask["approval_ref"]
        .as_str()
        .expect("approval ref")
        .to_string();
    {
        let mut session = bridge.session().lock().await;
        assert_eq!(
            session
                .attribute("#go", "data-spiral-clicked")
                .await
                .expect("attr"),
            None,
            "nothing executed before the operator grant"
        );
    }
    assert!(bridge.operator_grant(&reference), "operator grant");
    let clicked = client
        .call(
            "input.click",
            json!({"context": context, "selector": "#go", "approvalRef": reference}),
        )
        .await;
    assert_success(&clicked);
    {
        let mut session = bridge.session().lock().await;
        assert_eq!(
            session
                .attribute("#go", "data-spiral-clicked")
                .await
                .expect("attr"),
            Some("true".to_string()),
            "the granted click executed in the renderer"
        );
    }

    // Navigate to unenrolled B (plain navigation allows),
    // then every mutating command denies with nothing
    // executed — the gate posture BiDi inherits unchanged.
    let page_b = format!("{origin_b}/page");
    let navigated = client
        .call(
            "browsingContext.navigate",
            json!({"context": context, "url": page_b}),
        )
        .await;
    let result = assert_success(&navigated).clone();
    assert_eq!(result["url"], json!(page_b));

    for (method, params) in [
        (
            "input.click",
            json!({"context": context, "selector": "#go"}),
        ),
        (
            "input.typeText",
            json!({"context": context, "selector": "#q", "text": "pwned"}),
        ),
        (
            "input.submitForm",
            json!({"context": context, "selector": "#login"}),
        ),
    ] {
        let denied = client.call(method, params).await;
        let message = assert_error(&denied, "unknown error");
        assert!(
            message.contains("denied by policy"),
            "{method} denied on unenrolled B: {message}"
        );
        assert!(
            !message.contains("approval_required"),
            "{method} denied, not asked, on B: {message}"
        );
    }
    {
        let mut session = bridge.session().lock().await;
        assert_eq!(session.current_origin().as_deref(), Some(origin_b.as_str()));
        assert_eq!(
            session
                .attribute("#go", "data-spiral-clicked")
                .await
                .expect("attr"),
            None,
            "denied click executed nothing on B"
        );
    }

    // Subset refusals stay named and in-band: wrong
    // context, unknown param, unsupported wait value,
    // standard commands outside the subset, unknown method.
    let wrong_context = client
        .call(
            "browsingContext.navigate",
            json!({"context": "no-such-context", "url": page_a}),
        )
        .await;
    assert_error(&wrong_context, "no such browsing context");

    let bogus_param = client
        .call(
            "browsingContext.navigate",
            json!({"context": context, "url": page_a, "bogus": true}),
        )
        .await;
    let message = assert_error(&bogus_param, "invalid argument");
    assert!(message.contains("\"bogus\""), "{message}");

    let wait_none = client
        .call(
            "browsingContext.navigate",
            json!({"context": context, "url": page_a, "wait": "none"}),
        )
        .await;
    let message = assert_error(&wait_none, "invalid argument");
    assert!(message.contains("wait"), "{message}");

    let evaluate = client
        .call(
            "script.evaluate",
            json!({"context": context, "expression": "1 + 1"}),
        )
        .await;
    assert_error(&evaluate, "unsupported operation");

    let perform = client
        .call(
            "input.performActions",
            json!({"context": context, "actions": []}),
        )
        .await;
    assert_error(&perform, "unsupported operation");

    let bogus = client.call("totally.bogus", json!({})).await;
    assert_error(&bogus, "unknown command");

    // session.end closes the BiDi session (the bridge's
    // page session is the embedder's and stays put); a
    // fresh session.new mints a new id on the same socket.
    let ended = client.call("session.end", json!({})).await;
    assert_success(&ended);
    let tree = client.call("browsingContext.getTree", json!({})).await;
    assert_error(&tree, "invalid session id");

    let recreated = client.call("session.new", json!({})).await;
    let result = assert_success(&recreated).clone();
    assert_ne!(
        result["sessionId"].as_str(),
        Some(session_id.as_str()),
        "a fresh session id is minted"
    );
    let ended = client.call("session.end", json!({})).await;
    assert_success(&ended);

    client.close().await;
    server_handle.abort();
    fixture_a.abort();
    fixture_b.abort();

    // The ledger records the executions BiDi drove (two
    // navigations, one snapshot, the approved click) at
    // the trust actually used, by digest only: denied and
    // asked calls ledger nothing.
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
    assert!(
        !ledger_text.contains("Hello BiDi"),
        "no page text in the ledger"
    );
    assert_eq!(runtime.ledger().verify().expect("verify"), 4);
    let _ = std::fs::remove_dir_all(&dir);
}
