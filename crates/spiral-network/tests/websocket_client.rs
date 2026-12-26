//! M2-10 integration tests: WebSocket client against a loopback
//! RFC 6455 server thread (handshake validation, masked client
//! frames, echo, close).

mod common;

use std::sync::{Arc, Mutex};

use common::{header_value, loopback_client, spawn_recording_ws_server, spawn_ws_server};
use spiral_core::Url;
use spiral_net::EgressPolicy;
use spiral_network::policy::{CspFetchKind, ResponseSecurityHeaders};
use spiral_network::{SecurityContext, WebSocketMessage};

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

// --- M3-47 review round: WebSocket `Origin` on the upgrade ---

fn websocket_document_context(document: &str) -> SecurityContext {
    SecurityContext {
        document_url: Url::parse(document).expect("document url"),
        document_headers: ResponseSecurityHeaders::default(),
        is_navigation: false,
        fetch_kind: CspFetchKind::Connect,
        navigation_initiator: None,
    }
}

/// The recorded handshake request, after the server echoes the
/// close frame back (so the recording is fully populated).
async fn recorded_handshake(recorded: &Arc<Mutex<Option<String>>>) -> String {
    // The server records before replying 101, so by the time the
    // client handshake completes the recording is present; poll
    // briefly to keep the assertion from depending on scheduling.
    for _ in 0..100 {
        if let Some(request) = recorded.lock().expect("recorded lock").clone() {
            return request;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("upgrade request was never recorded");
}

#[tokio::test]
async fn websocket_under_document_context_sends_serialised_origin() {
    // M3-47 review round: a page-initiated WebSocket carries the
    // document's serialised origin. Removing the `Origin`
    // emission in `perform_handshake` (or the `ws_origin`
    // computation in `connect_websocket`) must fail this test.
    let (port, recorded) = spawn_recording_ws_server();
    let client = loopback_client();
    client.set_security_context(Some(websocket_document_context("http://example.com/page")));

    let mut socket = client
        .connect_websocket(&format!("ws://127.0.0.1:{port}/chat"))
        .await
        .expect("handshake");
    socket.send_text("hello").await.expect("send text");
    assert_eq!(
        socket.recv().await.expect("recv"),
        Some(WebSocketMessage::Text("echo:hello".to_string()))
    );
    socket.close().await.expect("close");

    let request = recorded_handshake(&recorded).await;
    assert_eq!(
        header_value(&request, "origin").as_deref(),
        Some("http://example.com"),
        "upgrade carries the document's serialised origin: {request:?}"
    );
}

#[tokio::test]
async fn websocket_under_opaque_document_context_sends_null_origin() {
    // An opaque document origin serialises as `null` and the
    // handshake carries exactly that literal.
    let (port, recorded) = spawn_recording_ws_server();
    let client = loopback_client();
    client.set_security_context(Some(websocket_document_context("data:text/html,<p>hi</p>")));

    let mut socket = client
        .connect_websocket(&format!("ws://127.0.0.1:{port}/chat"))
        .await
        .expect("handshake");
    socket.close().await.expect("close");

    let request = recorded_handshake(&recorded).await;
    assert_eq!(
        header_value(&request, "origin").as_deref(),
        Some("null"),
        "opaque document sends Origin: null: {request:?}"
    );
}

#[tokio::test]
async fn websocket_under_navigation_context_sends_no_origin() {
    // A navigation context is not a page fetch: the handshake
    // carries no `Origin` at all (the `is_navigation` filter in
    // the `ws_origin` computation must hold).
    let (port, recorded) = spawn_recording_ws_server();
    let client = loopback_client();
    let mut context = websocket_document_context("http://example.com/page");
    context.is_navigation = true;
    client.set_security_context(Some(context));

    let mut socket = client
        .connect_websocket(&format!("ws://127.0.0.1:{port}/chat"))
        .await
        .expect("handshake");
    socket.close().await.expect("close");

    let request = recorded_handshake(&recorded).await;
    assert_eq!(
        header_value(&request, "origin"),
        None,
        "navigation dial sends no Origin: {request:?}"
    );
}

#[tokio::test]
async fn websocket_without_context_sends_no_origin() {
    // No installed context: unchanged pre-M3-47 handshake, no
    // `Origin` header.
    let (port, recorded) = spawn_recording_ws_server();

    let mut socket = loopback_client()
        .connect_websocket(&format!("ws://127.0.0.1:{port}/chat"))
        .await
        .expect("handshake");
    socket.close().await.expect("close");

    let request = recorded_handshake(&recorded).await;
    assert_eq!(
        header_value(&request, "origin"),
        None,
        "no-context dial sends no Origin: {request:?}"
    );
}
