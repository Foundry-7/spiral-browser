//! Integration test: page `fetch()` and `WebSocket` run
//! under a `Connect` security context in the renderer
//! (M3-90, ADR 0049).
//!
//! Drives the shell's own navigate path headless against
//! two loopback origins. The document on origin A calls
//! cross-origin `fetch()` on origin B and a page
//! `WebSocket` dials origin B's echo server:
//!
//! - a non-simple cross-origin fetch preflights first
//!   (its `OPTIONS` carries the document `Origin` and
//!   names the caller headers), then the actual request
//!   carries `Origin`, the caller headers and the body;
//!   the granted response body and exposed headers reach
//!   script, unexposed cross-origin headers do not;
//! - a preflighted fetch whose actual response carries no
//!   CORS grant is refused before script consumes it;
//! - a page WebSocket dial sends the document `Origin`
//!   on the handshake and delivers echo messages to
//!   `onmessage`, dialled through the same broker path
//!   as every renderer connection (`connect_websocket`
//!   gains its binary caller here; its `wss`
//!   Strict-Transport-Security recording is M3-47's,
//!   covered under `spiral-network`'s TLS tests — a
//!   windowed `wss` server cannot present a cert the
//!   renderer's webpki roots trust);
//! - a runaway `onmessage` handler aborts at the page
//!   execution deadline and the shell navigates and
//!   echoes again afterwards (fix round, PR #207).

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use spiral_browser::{fixture_by_name, ShellApp, WindowConfig};

/// Expected presented frame (M3-54): remote pages paint the
/// strip-subtracted viewport (1024x740 of the default
/// 1024x768 window), so expectations render at that size.
fn expected_frame(html: impl AsRef<str>) -> spiral_render::SoftwareRenderer {
    let dom = spiral_fmt::parse_html(html.as_ref()).expect("parse expected page");
    spiral_browser::slice::render_dom_frame_view(
        &dom,
        &spiral_fmt::Stylesheet::default(),
        &spiral_browser::slice::RenderImages::default(),
        &spiral_browser::slice::PageView {
            width: 1024.0,
            height: 740.0,
            scroll_y: 0.0,
            scale: 1.0,
            fragment: None,
        },
    )
    .expect("render expected page")
    .renderer
}

const FETCH_SCRIPT: &str = "fetch('__B_ORIGIN__/data', { method: 'PUT', \
    headers: { 'Content-Type': 'application/json', 'X-Custom': 'yes' }, body: '{\"n\":1}' }) \
    .then((r) => r.text().then((t) => { \
    document.getElementById('app').textContent = \
    'Fetch:' + r.status + ':' + t + ':' + r.headers.get('x-marker') + ':' + r.headers.get('x-secret'); })) \
    .catch(() => { document.getElementById('app').textContent = 'FetchError'; });";

const REFUSED_SCRIPT: &str = "fetch('__B_ORIGIN__/data-no-grant', { method: 'PUT', body: 'x' }) \
    .then((r) => r.text().then((t) => { \
    document.getElementById('app').textContent = 'Consumed:' + t; })) \
    .catch((e) => { document.getElementById('app').textContent = \
    'Refused:' + (e.message.indexOf('CORS actual response refused') >= 0 ? 'yes' : 'no'); });";

const WS_SCRIPT: &str = "const ws = new WebSocket('__B_WS__/echo'); \
    ws.onopen = () => { ws.send('hello-ws'); }; \
    ws.onmessage = (e) => { document.getElementById('app').textContent = 'WS:' + e.data; }; \
    ws.onerror = () => { document.getElementById('app').textContent = 'WSError'; };";

/// Fix round (PR #207): the message handler marks the page
/// and then loops forever. Under the execution deadline it
/// aborts after `PAGE_EXEC_BUDGET` and the renderer stays
/// responsive; unbounded, it wedges the renderer task and
/// the phases below time out instead of completing.
const RUNAWAY_WS_SCRIPT: &str = "const ws = new WebSocket('__B_WS__/echo'); \
    ws.onopen = () => { ws.send('runaway'); }; \
    ws.onmessage = () => { document.getElementById('app').textContent = 'WSHandlerStarted'; while (true) {} }; \
    ws.onerror = () => { document.getElementById('app').textContent = 'WSError'; };";

fn page_html(app_text: &str, script: &str) -> String {
    format!(
        "<html><head><title>Connect Fixture</title></head>\
         <body><div id=\"app\">{app_text}</div>\
         <script>{script}</script></body></html>"
    )
}

#[derive(Debug, Clone)]
struct Recorded {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body: String,
}

impl Recorded {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }
}

/// Loopback HTTP server recording every request and
/// answering through `handler` (method, path, headers,
/// body) -> (status line, extra headers, body).
struct HttpServer {
    port: u16,
    requests: Arc<Mutex<Vec<Recorded>>>,
}

impl HttpServer {
    fn start<H>(handler: H) -> Self
    where
        H: Fn(&Recorded) -> (String, Vec<(String, String)>, String) + Send + Sync + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind http server");
        let port = listener.local_addr().expect("server addr").port();
        let requests: Arc<Mutex<Vec<Recorded>>> = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&requests);
        let handler = Arc::new(handler);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                let recorded = Arc::clone(&recorded);
                let handler = Arc::clone(&handler);
                std::thread::spawn(move || {
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
                    let mut received: Vec<u8> = Vec::new();
                    let mut buf = [0u8; 4096];
                    let header_end = loop {
                        if let Some(pos) = received.windows(4).position(|w| w == b"\r\n\r\n") {
                            break pos + 4;
                        }
                        match stream.read(&mut buf) {
                            Ok(0) | Err(_) => return,
                            Ok(n) => received.extend_from_slice(&buf[..n]),
                        }
                    };
                    let head = String::from_utf8_lossy(&received[..header_end]).into_owned();
                    let mut lines = head.lines();
                    let request_line = lines.next().unwrap_or_default().to_string();
                    let mut parts = request_line.split_whitespace();
                    let method = parts.next().unwrap_or_default().to_string();
                    let path = parts.next().unwrap_or_default().to_string();
                    let mut headers: Vec<(String, String)> = Vec::new();
                    let mut content_length = 0usize;
                    for line in lines {
                        if let Some((name, value)) = line.split_once(':') {
                            let name = name.trim().to_ascii_lowercase();
                            let value = value.trim().to_string();
                            if name == "content-length" {
                                content_length = value.parse().unwrap_or(0);
                            }
                            headers.push((name, value));
                        }
                    }
                    while received.len() < header_end + content_length {
                        match stream.read(&mut buf) {
                            Ok(0) | Err(_) => break,
                            Ok(n) => received.extend_from_slice(&buf[..n]),
                        }
                    }
                    let body = String::from_utf8_lossy(
                        &received[header_end..(header_end + content_length).min(received.len())],
                    )
                    .into_owned();
                    let record = Recorded {
                        method,
                        path,
                        headers,
                        body,
                    };
                    recorded.lock().expect("requests lock").push(record.clone());
                    let (status, extra, response_body) = handler(&record);
                    let mut response = format!(
                        "HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n",
                        response_body.len()
                    );
                    for (name, value) in &extra {
                        response.push_str(&format!("{name}: {value}\r\n"));
                    }
                    response.push_str("\r\n");
                    response.push_str(&response_body);
                    let _ = stream.write_all(response.as_bytes());
                });
            }
        });
        Self { port, requests }
    }

    fn origin(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    fn requests(&self) -> Vec<Recorded> {
        self.requests.lock().expect("requests lock").clone()
    }
}

/// Minimal RFC 6455 echo server for one page WebSocket:
/// records each upgrade request head, answers 101, then
/// echoes text/binary frames (ping -> pong, close -> close).
struct WsEchoServer {
    port: u16,
    handshakes: Arc<Mutex<Vec<String>>>,
}

impl WsEchoServer {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind ws server");
        let port = listener.local_addr().expect("server addr").port();
        let handshakes: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&handshakes);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                let recorded = Arc::clone(&recorded);
                std::thread::spawn(move || {
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(15)));
                    let mut received: Vec<u8> = Vec::new();
                    let mut buf = [0u8; 4096];
                    let header_end = loop {
                        if let Some(pos) = received.windows(4).position(|w| w == b"\r\n\r\n") {
                            break pos + 4;
                        }
                        match stream.read(&mut buf) {
                            Ok(0) | Err(_) => return,
                            Ok(n) => received.extend_from_slice(&buf[..n]),
                        }
                    };
                    let head = String::from_utf8_lossy(&received[..header_end]).into_owned();
                    recorded.lock().expect("handshakes lock").push(head.clone());
                    let key = head
                        .lines()
                        .find_map(|line| {
                            let (name, value) = line.split_once(':')?;
                            name.trim()
                                .eq_ignore_ascii_case("sec-websocket-key")
                                .then(|| value.trim().to_string())
                        })
                        .expect("client key present");
                    let accept = spiral_network::websocket::compute_accept_key(&key);
                    let response = format!(
                        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
                    );
                    if stream.write_all(response.as_bytes()).is_err() {
                        return;
                    }
                    // Echo loop over the buffered remainder
                    // plus fresh reads.
                    let mut pending: Vec<u8> = received[header_end..].to_vec();
                    loop {
                        let frame = match read_client_frame(&mut stream, &mut pending) {
                            Some(frame) => frame,
                            None => return,
                        };
                        let (opcode, payload) = frame;
                        let reply_opcode = match opcode {
                            1 | 2 => opcode,
                            9 => 10,
                            8 => {
                                let _ = write_server_frame(&mut stream, 8, &[0x03, 0xE8]);
                                return;
                            }
                            _ => return,
                        };
                        if write_server_frame(&mut stream, reply_opcode, &payload).is_err() {
                            return;
                        }
                    }
                });
            }
        });
        Self { port, handshakes }
    }

    fn origin(&self) -> String {
        format!("ws://127.0.0.1:{}", self.port)
    }
}

fn fill(stream: &mut std::net::TcpStream, pending: &mut Vec<u8>, needed: usize) -> bool {
    while pending.len() < needed {
        let mut buf = [0u8; 4096];
        match stream.read(&mut buf) {
            Ok(0) | Err(_) => return false,
            Ok(n) => pending.extend_from_slice(&buf[..n]),
        }
    }
    true
}

fn read_client_frame(
    stream: &mut std::net::TcpStream,
    pending: &mut Vec<u8>,
) -> Option<(u8, Vec<u8>)> {
    if !fill(stream, pending, 2) {
        return None;
    }
    let opcode = pending[0] & 0x0f;
    let masked = pending[1] & 0x80 != 0;
    let len7 = pending[1] & 0x7f;
    let mut consumed = 2usize;
    let payload_len: usize = match len7 {
        126 => {
            if !fill(stream, pending, consumed + 2) {
                return None;
            }
            let len = u16::from_be_bytes([pending[consumed], pending[consumed + 1]]) as usize;
            consumed += 2;
            len
        }
        127 => {
            if !fill(stream, pending, consumed + 8) {
                return None;
            }
            let mut bytes = [0u8; 8];
            bytes.copy_from_slice(&pending[consumed..consumed + 8]);
            consumed += 8;
            u64::from_be_bytes(bytes) as usize
        }
        n => n as usize,
    };
    let mask: [u8; 4] = if masked {
        if !fill(stream, pending, consumed + 4) {
            return None;
        }
        let mask = [
            pending[consumed],
            pending[consumed + 1],
            pending[consumed + 2],
            pending[consumed + 3],
        ];
        consumed += 4;
        mask
    } else {
        [0; 4]
    };
    if !fill(stream, pending, consumed + payload_len) {
        return None;
    }
    let mut payload: Vec<u8> = pending
        .drain(..consumed + payload_len)
        .skip(consumed)
        .collect();
    if masked {
        for (i, byte) in payload.iter_mut().enumerate() {
            *byte ^= mask[i % 4];
        }
    }
    Some((opcode, payload))
}

fn write_server_frame(
    stream: &mut std::net::TcpStream,
    opcode: u8,
    payload: &[u8],
) -> std::io::Result<()> {
    let mut frame = vec![0x80 | opcode];
    if payload.len() < 126 {
        frame.push(payload.len() as u8);
    } else if payload.len() <= u16::MAX as usize {
        frame.push(126);
        frame.extend_from_slice(&(payload.len() as u16).to_be_bytes());
    } else {
        frame.push(127);
        frame.extend_from_slice(&(payload.len() as u64).to_be_bytes());
    }
    frame.extend_from_slice(payload);
    stream.write_all(&frame)
}

fn shell() -> ShellApp {
    ShellApp::new(
        WindowConfig {
            ephemeral: true,
            ..WindowConfig::default()
        },
        fixture_by_name("alpha").expect("alpha fixture"),
    )
    .expect("shell app")
}

/// Poll until the remote frame is presented (or the deadline
/// passes, which fails the test with the shell's state).
fn drive_until_presented(app: &mut ShellApp) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !app.poll_renderer() {
        assert!(
            app.navigation_error().is_none(),
            "navigation failed: {:?}",
            app.navigation_error()
        );
        assert!(
            Instant::now() < deadline,
            "timed out waiting for renderer frame (pending: {:?})",
            app.current_url()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Drive retained-loop pumps (the window frame loop's
/// post-paint cadence) until `ready` holds or the deadline
/// passes (which fails the test).
fn pump_until(app: &mut ShellApp, ready: impl Fn(&mut ShellApp) -> bool, what: &str) {
    let deadline = Instant::now() + Duration::from_secs(25);
    loop {
        app.pump_retained_loop();
        let _ = app.poll_renderer();
        if ready(app) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "timed out pumping retained loop for {what} (url: {:?}, error: {:?})",
            app.current_url(),
            app.navigation_error()
        );
        assert!(
            app.navigation_error().is_none(),
            "navigation failed while pumping for {what}: {:?}",
            app.navigation_error()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn cross_origin_fetch_preflights_and_sends_document_origin() {
    // Origins are wired through holders because each
    // server's handler mentions the other's origin; both
    // are set before any navigation happens.
    let a_origin = Arc::new(Mutex::new(String::new()));
    let b_origin = Arc::new(Mutex::new(String::new()));
    let ws_origin = Arc::new(Mutex::new(String::new()));

    let b_origin_for_a = Arc::clone(&b_origin);
    let ws_origin_for_a = Arc::clone(&ws_origin);
    let server_a = HttpServer::start(move |req: &Recorded| {
        let b_origin = b_origin_for_a.lock().expect("b origin lock").clone();
        let ws_origin = ws_origin_for_a.lock().expect("ws origin lock").clone();
        let body = match req.path.as_str() {
            "/fetch-page" => {
                page_html("Original", &FETCH_SCRIPT.replace("__B_ORIGIN__", &b_origin))
            }
            "/refused-page" => page_html(
                "Original",
                &REFUSED_SCRIPT.replace("__B_ORIGIN__", &b_origin),
            ),
            "/ws-page" => page_html("Original", &WS_SCRIPT.replace("__B_WS__", &ws_origin)),
            "/runaway-ws-page" => page_html(
                "Original",
                &RUNAWAY_WS_SCRIPT.replace("__B_WS__", &ws_origin),
            ),
            _ => String::new(),
        };
        let status = if body.is_empty() {
            "404 Not Found".to_string()
        } else {
            "200 OK".to_string()
        };
        (
            status,
            vec![("content-type".to_string(), "text/html".to_string())],
            body,
        )
    });
    let a_for_b = Arc::clone(&a_origin);
    let server_b = HttpServer::start(move |req: &Recorded| {
        let a_origin = a_for_b.lock().expect("a origin lock").clone();
        if req.method == "OPTIONS" {
            (
                "204 No Content".to_string(),
                vec![
                    ("access-control-allow-origin".to_string(), a_origin),
                    (
                        "access-control-allow-methods".to_string(),
                        "PUT".to_string(),
                    ),
                    (
                        "access-control-allow-headers".to_string(),
                        "content-type, x-custom".to_string(),
                    ),
                ],
                String::new(),
            )
        } else if req.path == "/data" {
            (
                "200 OK".to_string(),
                vec![
                    ("access-control-allow-origin".to_string(), a_origin),
                    (
                        "access-control-expose-headers".to_string(),
                        "x-marker".to_string(),
                    ),
                    ("x-marker".to_string(), "yes-marker".to_string()),
                    ("x-secret".to_string(), "hidden".to_string()),
                    ("content-type".to_string(), "text/plain".to_string()),
                ],
                "payload-ok".to_string(),
            )
        } else {
            // /data-no-grant: preflight grants, actual does not.
            ("200 OK".to_string(), Vec::new(), "secret-body".to_string())
        }
    });
    let ws_server = WsEchoServer::start();
    *a_origin.lock().expect("a origin lock") = server_a.origin();
    *b_origin.lock().expect("b origin lock") = server_b.origin();
    *ws_origin.lock().expect("ws origin lock") = ws_server.origin();

    // --- Granted cross-origin fetch ---
    let mut app = shell();
    app.navigate_to(&format!("{}/fetch-page", server_a.origin()))
        .expect("navigate");
    drive_until_presented(&mut app);

    let expected = expected_frame(page_html(
        "Fetch:200:payload-ok:yes-marker:null",
        &FETCH_SCRIPT.replace("__B_ORIGIN__", &server_b.origin()),
    ));
    assert_eq!(
        app.frame().pixels(),
        expected.pixels(),
        "presented frame must show the fetch result (body + exposed header, secret hidden)"
    );
    let original = expected_frame(page_html(
        "Original",
        &FETCH_SCRIPT.replace("__B_ORIGIN__", &server_b.origin()),
    ));
    assert_ne!(
        app.frame().pixels(),
        original.pixels(),
        "control: the unscripted page differs"
    );

    let recorded = server_b.requests();
    assert_eq!(
        recorded
            .iter()
            .map(|r| r.method.as_str())
            .collect::<Vec<_>>(),
        vec!["OPTIONS", "PUT"],
        "preflight then actual: {recorded:?}"
    );
    let preflight = &recorded[0];
    assert_eq!(
        preflight.header("origin"),
        Some(server_a.origin().as_str()),
        "preflight carries the document Origin"
    );
    assert_eq!(
        preflight.header("access-control-request-method"),
        Some("PUT")
    );
    let acrh = preflight
        .header("access-control-request-headers")
        .unwrap_or_default();
    assert!(
        acrh.contains("x-custom") && acrh.contains("content-type"),
        "preflight names the caller headers: {acrh:?}"
    );
    let actual = &recorded[1];
    assert_eq!(
        actual.header("origin"),
        Some(server_a.origin().as_str()),
        "actual request carries the document Origin"
    );
    assert_eq!(actual.header("x-custom"), Some("yes"));
    assert_eq!(actual.header("content-type"), Some("application/json"));
    assert_eq!(actual.body, "{\"n\":1}");

    // --- Ungranted actual response is refused ---
    let mut app = shell();
    app.navigate_to(&format!("{}/refused-page", server_a.origin()))
        .expect("navigate");
    drive_until_presented(&mut app);
    let expected = expected_frame(page_html(
        "Refused:yes",
        &REFUSED_SCRIPT.replace("__B_ORIGIN__", &server_b.origin()),
    ));
    assert_eq!(
        app.frame().pixels(),
        expected.pixels(),
        "ungranted actual response must reject the fetch, not reach script"
    );
    let recorded = server_b.requests();
    assert_eq!(
        recorded
            .iter()
            .map(|r| r.method.as_str())
            .collect::<Vec<_>>(),
        vec!["OPTIONS", "PUT", "OPTIONS", "PUT"],
        "the refused fetch also preflighted then sent its actual request: {recorded:?}"
    );

    // --- Page WebSocket through the production dial path ---
    let mut app = shell();
    app.navigate_to(&format!("{}/ws-page", server_a.origin()))
        .expect("navigate");
    drive_until_presented(&mut app);

    let expected = expected_frame(page_html(
        "WS:hello-ws",
        &WS_SCRIPT.replace("__B_WS__", &ws_server.origin()),
    ));
    let expected_pixels = expected.pixels().to_vec();
    pump_until(
        &mut app,
        |app| app.frame().pixels() == expected_pixels.as_slice(),
        "websocket echo delivery",
    );

    let handshakes = ws_server
        .handshakes
        .lock()
        .expect("handshakes lock")
        .clone();
    assert_eq!(handshakes.len(), 1, "one dial: {handshakes:?}");
    let head = &handshakes[0];
    assert!(
        head.lines().any(|line| {
            let lower = line.to_ascii_lowercase();
            lower == format!("origin: {}", server_a.origin())
        }),
        "handshake carries the document Origin: {head:?}"
    );
    assert!(
        head.lines()
            .any(|line| line.to_ascii_lowercase().starts_with("upgrade: websocket")),
        "handshake is a WebSocket upgrade: {head:?}"
    );
    assert_eq!(app.navigation_error(), None);

    // --- Runaway message handler aborts, renderer survives ---
    // Fix round (PR #207): `onmessage` loops forever after
    // marking the page. The handler must abort at the
    // execution deadline — the marked frame presents, and
    // the same shell then navigates and echoes again. An
    // unbounded handler wedges the renderer task, so the
    // drives below time out and fail rather than complete.
    app.navigate_to(&format!("{}/runaway-ws-page", server_a.origin()))
        .expect("navigate to runaway page");
    drive_until_presented(&mut app);
    let runaway_pixels = expected_frame(page_html(
        "WSHandlerStarted",
        &RUNAWAY_WS_SCRIPT.replace("__B_WS__", &ws_server.origin()),
    ))
    .pixels()
    .to_vec();
    pump_until(
        &mut app,
        |app| app.frame().pixels() == runaway_pixels.as_slice(),
        "runaway handler abort presentation",
    );

    app.navigate_to(&format!("{}/ws-page", server_a.origin()))
        .expect("navigate after runaway handler");
    drive_until_presented(&mut app);
    pump_until(
        &mut app,
        |app| app.frame().pixels() == expected_pixels.as_slice(),
        "websocket echo after runaway handler",
    );
    let handshakes = ws_server
        .handshakes
        .lock()
        .expect("handshakes lock")
        .clone();
    assert_eq!(
        handshakes.len(),
        3,
        "normal, runaway and recovery dials: {handshakes:?}"
    );
    assert_eq!(app.navigation_error(), None);
}
