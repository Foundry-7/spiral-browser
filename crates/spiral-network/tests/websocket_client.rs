//! M2-10 integration tests: WebSocket client against a loopback
//! RFC 6455 server thread (handshake validation, masked client
//! frames, echo, close).

mod common;

use std::io::{Read, Write};
use std::net::TcpListener;

use common::loopback_client;
use spiral_net::EgressPolicy;
use spiral_network::websocket::compute_accept_key;
use spiral_network::WebSocketMessage;

/// Extract a header value from the raw handshake request.
fn header_value(request: &str, name: &str) -> Option<String> {
    request.lines().find_map(|line| {
        let (n, v) = line.split_once(':')?;
        if n.trim().eq_ignore_ascii_case(name) {
            Some(v.trim().to_string())
        } else {
            None
        }
    })
}

/// Read one masked client frame; returns (opcode, payload).
fn read_client_frame(stream: &mut std::net::TcpStream) -> Option<(u8, Vec<u8>)> {
    let mut head = [0u8; 2];
    stream.read_exact(&mut head).ok()?;
    let opcode = head[0] & 0x0f;
    let masked = head[1] & 0x80 != 0;
    assert!(masked, "client frames must be masked");
    let len7 = head[1] & 0x7f;
    let len: usize = match len7 {
        126 => {
            let mut ext = [0u8; 2];
            stream.read_exact(&mut ext).ok()?;
            u16::from_be_bytes(ext) as usize
        }
        127 => {
            let mut ext = [0u8; 8];
            stream.read_exact(&mut ext).ok()?;
            u64::from_be_bytes(ext) as usize
        }
        n => n as usize,
    };
    let mut mask = [0u8; 4];
    stream.read_exact(&mut mask).ok()?;
    let mut payload = vec![0u8; len];
    stream.read_exact(&mut payload).ok()?;
    for (i, b) in payload.iter_mut().enumerate() {
        *b ^= mask[i % 4];
    }
    Some((opcode, payload))
}

/// Write one unmasked server frame.
fn write_server_frame(stream: &mut std::net::TcpStream, opcode: u8, payload: &[u8]) {
    let mut out = vec![0x80 | opcode];
    let len = payload.len();
    if len < 126 {
        out.push(len as u8);
    } else if len <= u16::MAX as usize {
        out.push(126);
        out.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        out.push(127);
        out.extend_from_slice(&(len as u64).to_be_bytes());
    }
    out.extend_from_slice(payload);
    let _ = stream.write_all(&out);
    let _ = stream.flush();
}

fn spawn_ws_server() -> u16 {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind ws server");
    let port = listener.local_addr().expect("addr").port();
    std::thread::spawn(move || {
        let Ok((mut stream, _)) = listener.accept() else {
            return;
        };
        // Read handshake headers.
        let mut raw = Vec::new();
        let mut byte = [0u8; 1];
        while !raw.ends_with(b"\r\n\r\n") {
            match stream.read(&mut byte) {
                Ok(1) => raw.push(byte[0]),
                _ => return,
            }
        }
        let request = String::from_utf8_lossy(&raw).into_owned();
        assert!(
            request.starts_with("GET /chat "),
            "unexpected request line: {request:?}"
        );
        assert_eq!(
            header_value(&request, "sec-websocket-version").as_deref(),
            Some("13")
        );
        let key = header_value(&request, "sec-websocket-key").expect("client key");
        let accept = compute_accept_key(&key);
        let response = format!(
            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
        );
        if stream.write_all(response.as_bytes()).is_err() {
            return;
        }
        loop {
            let Some((opcode, payload)) = read_client_frame(&mut stream) else {
                return;
            };
            match opcode {
                1 => {
                    let mut echo = b"echo:".to_vec();
                    echo.extend_from_slice(&payload);
                    write_server_frame(&mut stream, 1, &echo);
                }
                2 => write_server_frame(&mut stream, 2, &payload),
                8 => {
                    write_server_frame(&mut stream, 8, &[]);
                    return;
                }
                9 => write_server_frame(&mut stream, 10, &payload),
                _ => return,
            }
        }
    });
    port
}

#[tokio::test]
async fn websocket_echo_over_loopback() {
    let port = spawn_ws_server();
    let mut socket = loopback_client()
        .connect_websocket(&format!("ws://127.0.0.1:{port}/chat"))
        .await
        .expect("handshake");
    socket.send_text("hello").await.expect("send text");
    assert_eq!(
        socket.recv().await.expect("recv"),
        Some(WebSocketMessage::Text("echo:hello".to_string()))
    );
    socket.send_binary(&[1, 2, 3]).await.expect("send binary");
    assert_eq!(
        socket.recv().await.expect("recv binary"),
        Some(WebSocketMessage::Binary(vec![1, 2, 3]))
    );
    socket.close().await.expect("close");
    assert!(socket.is_closed());
}

#[tokio::test]
async fn websocket_rejects_http_scheme() {
    let result = loopback_client()
        .connect_websocket("http://127.0.0.1:9/chat")
        .await;
    assert!(result.is_err(), "http:// is not a WebSocket scheme");
    let msg = result.err().expect("error").to_string();
    assert!(msg.contains("ws://"), "got: {msg}");
}

#[tokio::test]
async fn websocket_egress_denied_under_confined_policy() {
    let mut client = loopback_client();
    client.set_egress_policy(Some(EgressPolicy::confined()));
    // Literal metadata host: refused before dialling.
    let result = client.connect_websocket("ws://169.254.169.254/chat").await;
    let msg = result.err().expect("confined ws refused").to_string();
    assert!(msg.contains("egress denied"), "got: {msg}");
}
