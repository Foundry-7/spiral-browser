//! M3-34 slice 1: the client's connect seam.
//!
//! With a [`Connector`] installed the client neither resolves nor
//! dials; HTTP and WebSockets run over the stream it returns. The
//! end-to-end cases drive the client through a test broker that
//! dials with [`DirectConnector`] and hands the connected socket
//! over a real `spiral-socket-handoff` channel — the shape the
//! sandboxed renderer and the browser's broker take in slice 2.

mod common;

use std::net::IpAddr;
use std::sync::{Arc, Mutex as StdMutex};

use common::{ok, redirect, spawn_ws_server, start, FixedResolver};
use spiral_net::EgressPolicy;
use spiral_network::{
    document_security_context, navigation_security_context, Client, ConnectErrorKind,
    ConnectFuture, ConnectPurpose, ConnectRequest, Connector, DirectConnector,
    ResponseSecurityHeaders, WebSocketMessage,
};
use spiral_socket_handoff::HandoffChannel;

/// A resolver that always fails: installed on clients that must
/// not resolve (a connector is installed).
struct NoResolver;

impl spiral_net::Resolver for NoResolver {
    fn resolve(
        &self,
        domain: &str,
    ) -> impl std::future::Future<Output = spiral_core::Result<Vec<IpAddr>>> + Send {
        let domain = domain.to_string();
        async move {
            Err(spiral_core::Error::Network(format!(
                "test resolver must not be consulted (asked for {domain})"
            )))
        }
    }
}

fn loopback() -> FixedResolver {
    FixedResolver(IpAddr::from([127, 0, 0, 1]))
}

fn channel_pair() -> (HandoffChannel, HandoffChannel) {
    #[cfg(unix)]
    {
        let (a, b) = tokio::net::UnixStream::pair().expect("unix pair");
        (HandoffChannel::new(a), HandoffChannel::new(b))
    }
    #[cfg(windows)]
    {
        let (a, b) = tokio::io::duplex(64 * 1024);
        (
            HandoffChannel::new(a, Some(std::process::id())),
            HandoffChannel::new(b, None),
        )
    }
}

/// Renderer-side test connector: asks the broker over a handoff
/// channel and adopts the socket it receives.
struct BrokeredTestConnector {
    channel: tokio::sync::Mutex<HandoffChannel>,
}

impl Connector for BrokeredTestConnector {
    fn connect<'a>(&'a self, request: &'a ConnectRequest) -> ConnectFuture<'a> {
        Box::pin(async move {
            use spiral_network::ConnectError;
            let other =
                |e: std::io::Error| ConnectError::new(ConnectErrorKind::Other, e.to_string());
            let purpose = match request.purpose {
                ConnectPurpose::Fetch { top_level } => format!("fetch:{top_level}"),
                ConnectPurpose::WebSocket => "websocket".to_string(),
            };
            let line = format!("{}|{}|{purpose}", request.host, request.port);
            let mut channel = self.channel.lock().await;
            channel.send(line.as_bytes(), None).await.map_err(other)?;
            let reply = channel
                .recv()
                .await
                .map_err(other)?
                .ok_or_else(|| ConnectError::new(ConnectErrorKind::Other, "broker closed"))?;
            match reply.socket {
                Some(socket) => {
                    socket.set_nonblocking(true).map_err(other)?;
                    tokio::net::TcpStream::from_std(socket).map_err(other)
                }
                None => Err(ConnectError::new(
                    ConnectErrorKind::Denied,
                    String::from_utf8_lossy(&reply.payload).into_owned(),
                )),
            }
        })
    }
}

/// Browser-side test broker: dials each request with `direct` and
/// hands the connected socket back. Records every request line.
fn spawn_broker(
    mut channel: HandoffChannel,
    direct: DirectConnector<FixedResolver>,
) -> Arc<StdMutex<Vec<String>>> {
    let seen = Arc::new(StdMutex::new(Vec::new()));
    let log = Arc::clone(&seen);
    tokio::spawn(async move {
        while let Ok(Some(frame)) = channel.recv().await {
            let line = String::from_utf8_lossy(&frame.payload).into_owned();
            log.lock().unwrap().push(line.clone());
            let mut parts = line.split('|');
            let host = parts.next().unwrap_or_default().to_string();
            let port: u16 = parts.next().and_then(|p| p.parse().ok()).unwrap_or(0);
            let request = ConnectRequest {
                host,
                port,
                scheme: "ws".to_string(),
                purpose: ConnectPurpose::WebSocket,
            };
            let sent = match direct.connect(&request).await {
                Ok(stream) => {
                    let socket = stream.into_std().expect("into std");
                    let sent = channel.send(b"ok", Some(&socket)).await;
                    drop(socket); // the broker keeps no descriptor
                    sent
                }
                Err(e) => channel.send(e.to_string().as_bytes(), None).await,
            };
            if sent.is_err() {
                return;
            }
        }
    });
    seen
}

fn brokered_client(
    direct: DirectConnector<FixedResolver>,
) -> (Client<NoResolver>, Arc<StdMutex<Vec<String>>>) {
    let (browser, renderer) = channel_pair();
    let seen = spawn_broker(browser, direct);
    let mut client = Client::new(NoResolver);
    client.set_connector(Some(Arc::new(BrokeredTestConnector {
        channel: tokio::sync::Mutex::new(renderer),
    })));
    (client, seen)
}

#[tokio::test]
async fn http_fetch_runs_over_a_brokered_socket() {
    let server = start(|_| ok("brokered"));
    let (client, seen) = brokered_client(DirectConnector::new(loopback()));
    let response = client
        .get(&format!("{}/page", server.base()))
        .await
        .expect("fetch");
    assert_eq!(response.status, 200);
    assert_eq!(response.body, b"brokered");
    // The client asked the broker (it never resolved: NoResolver),
    // as a top-level fetch, and the pooled connection served a
    // second request without a second broker round trip.
    let again = client
        .get(&format!("{}/again", server.base()))
        .await
        .expect("refetch");
    assert_eq!(again.body, b"brokered");
    let seen = seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 1, "pooled reuse should not re-dial: {seen:?}");
    assert!(
        seen[0].starts_with("127.0.0.1|") && seen[0].ends_with("|fetch:true"),
        "{seen:?}"
    );
    assert_eq!(server.paths(), vec!["/page", "/again"]);
}

#[tokio::test]
async fn websocket_runs_over_a_brokered_socket() {
    let port = spawn_ws_server();
    let (client, seen) = brokered_client(DirectConnector::new(loopback()));
    let mut socket = client
        .connect_websocket(&format!("ws://127.0.0.1:{port}/chat"))
        .await
        .expect("handshake over the brokered socket");
    socket.send_text("hello").await.expect("send");
    assert_eq!(
        socket.recv().await.expect("recv"),
        Some(WebSocketMessage::Text("echo:hello".to_string()))
    );
    socket.close().await.expect("close");
    assert_eq!(
        seen.lock().unwrap()[0],
        format!("127.0.0.1|{port}|websocket")
    );
}

#[tokio::test]
async fn broker_refusal_surfaces_as_a_network_error() {
    let server = start(|_| ok("unreachable"));
    let confined =
        DirectConnector::new(loopback()).with_egress_policy(Some(EgressPolicy::confined()));
    let (client, _) = brokered_client(confined);
    let Err(err) = client.get(&format!("{}/", server.base())).await else {
        panic!("confined broker must refuse loopback");
    };
    assert!(err.to_string().contains("egress denied"), "{err}");
    assert_eq!(server.accept_count(), 0, "nothing was dialled");
}

#[tokio::test]
async fn direct_connector_classifies_failures() {
    // Denied: confined egress refuses loopback before any dial.
    let request = |port| ConnectRequest {
        host: "localhost".to_string(),
        port,
        scheme: "http".to_string(),
        purpose: ConnectPurpose::Fetch { top_level: false },
    };
    let confined =
        DirectConnector::new(loopback()).with_egress_policy(Some(EgressPolicy::confined()));
    assert_eq!(
        confined.connect(&request(80)).await.unwrap_err().kind,
        ConnectErrorKind::Denied
    );

    // Dns: the resolver fails.
    let failing = DirectConnector::new(NoResolver);
    assert_eq!(
        failing.connect(&request(80)).await.unwrap_err().kind,
        ConnectErrorKind::Dns
    );

    // Refused: nothing listens on a just-released port.
    let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = closed.local_addr().unwrap().port();
    drop(closed);
    let direct = DirectConnector::new(loopback());
    assert_eq!(
        direct.connect(&request(port)).await.unwrap_err().kind,
        ConnectErrorKind::Refused
    );
}

/// Review round 3 on M3-24: a subresource fetch under a
/// document security context (a page script fetch) must
/// reach the broker as `Fetch { top_level: false }` on
/// the initial dial AND on redirect hops, so Local
/// Network Access applies; only a real navigation context
/// stays top-level. Cookie first-party-ness is unchanged.
#[tokio::test]
async fn document_context_fetches_are_not_top_level_to_the_broker() {
    let target = start(|_| ok("script"));
    let target_base = target.base();
    let source = start(move |_| redirect(&format!("{target_base}/final.js")));
    let (client, seen) = brokered_client(DirectConnector::new(loopback()));
    let document = spiral_core::Url::parse(&source.base()).expect("document url");
    client.set_security_context(Some(document_security_context(
        &document,
        &ResponseSecurityHeaders::default(),
        &[],
        None,
    )));
    let response = client
        .get(&format!("{}/app.js", source.base()))
        .await
        .expect("script fetch follows redirect");
    assert_eq!(response.body, b"script");
    let seen = seen.lock().unwrap().clone();
    assert_eq!(
        seen.len(),
        2,
        "redirect hop to another origin must re-dial: {seen:?}"
    );
    assert!(
        seen.iter().all(|line| line.ends_with("|fetch:false")),
        "every hop must be a subresource connect: {seen:?}"
    );

    // Control: a navigation context stays top-level.
    let (nav_client, nav_seen) = brokered_client(DirectConnector::new(loopback()));
    let nav_document = spiral_core::Url::parse(&target.base()).expect("navigation url");
    nav_client.set_security_context(Some(navigation_security_context(&nav_document)));
    nav_client
        .get(&format!("{}/final.js", target.base()))
        .await
        .expect("navigation fetch");
    let nav_seen = nav_seen.lock().unwrap().clone();
    assert!(
        nav_seen.iter().all(|line| line.ends_with("|fetch:true")),
        "navigation must stay top-level: {nav_seen:?}"
    );
}
