//! M2-10 integration tests: WebSocket client against a loopback
//! RFC 6455 server thread (handshake validation, masked client
//! frames, echo, close).

mod common;

use common::{loopback_client, spawn_ws_server};
use spiral_net::EgressPolicy;
use spiral_network::WebSocketMessage;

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
