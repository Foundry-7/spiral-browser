//! M3-34 slice 2: the renderer socket broker (ADR 0039).
//!
//! In-process cases drive `serve_broker` and `BrokeredConnector`
//! over a real `spiral-socket-handoff` channel and prove each
//! refusal: wrong token, no navigation in flight, spent budget,
//! WebSocket purpose, and an egress-denied resolved set. The
//! end-to-end case spawns the real `spiral-renderer` through
//! `RendererHost` with a confined broker egress policy: the page
//! does not load and the server sees no connection, so the
//! renderer's fetch went through the browser's policy — it did not
//! dial itself.

#![cfg(any(unix, windows))]

use std::io::{Read, Write};
use std::net::{IpAddr, TcpListener};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use spiral_browser::broker::{
    new_token, serve_broker, BrokerClient, BrokerPolicy, BrokeredConnector, NavigationGrants,
    NAVIGATION_CONNECT_BUDGET,
};
use spiral_browser::local_network::{
    Initiator, LocalNetworkAccess, NetworkPermission, PromptAnswer,
};
use spiral_browser::RendererHost;
use spiral_core::{IPCMessage, RendererToBrowser, TabId};
use spiral_net::EgressPolicy;
use spiral_network::{
    ConnectErrorKind, ConnectPurpose, ConnectRequest, Connector, DirectConnector,
};
use spiral_socket_handoff::HandoffChannel;

/// Resolves every name to 127.0.0.1.
#[derive(Clone)]
struct Loopback;

impl spiral_net::Resolver for Loopback {
    async fn resolve(&self, domain: &str) -> spiral_core::Result<Vec<IpAddr>> {
        if domain == "slow.test" {
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
        Ok(vec![IpAddr::from([127, 0, 0, 1])])
    }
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

/// A loopback server that answers each connection with `hello\n`
/// and counts connections.
fn greeter() -> (u16, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let accepted = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&accepted);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            count.fetch_add(1, Ordering::SeqCst);
            let _ = stream.write_all(b"hello\n");
        }
    });
    (port, accepted)
}

struct Harness {
    policy: BrokerPolicy,
    grants: NavigationGrants,
    client: Arc<BrokerClient>,
    served: tokio::task::JoinHandle<spiral_core::Result<()>>,
}

async fn harness(egress: Option<EgressPolicy>, present: Option<&str>) -> Harness {
    let policy = BrokerPolicy {
        grants: NavigationGrants::default(),
        initiator: Initiator::new("https://app.example:443"),
        local_network: LocalNetworkAccess::interactive(None),
        cookies: std::sync::Arc::new(spiral_network::LocalCookieStore::new(
            spiral_network::CookieJar::new(),
        )),
        site: spiral_network::Origin::parse("https://app.example"),
        dials: Default::default(),
    };
    let token = new_token().unwrap();
    let (browser, renderer) = channel_pair();
    let grants = policy.grants.clone();
    let direct = DirectConnector::new(Loopback).with_egress_policy(egress);
    let served = {
        let (policy, token) = (policy.clone(), token.clone());
        tokio::spawn(async move { serve_broker(browser, &token, policy, direct).await })
    };
    let client = BrokerClient::hello(renderer, present.unwrap_or(&token))
        .await
        .unwrap();
    Harness {
        policy,
        grants,
        client,
        served,
    }
}

fn request(port: u16, purpose: ConnectPurpose) -> ConnectRequest {
    ConnectRequest {
        host: "fixture.test".to_string(),
        port,
        scheme: "https".to_string(),
        purpose,
    }
}

const NAV: ConnectPurpose = ConnectPurpose::Fetch { top_level: true };

#[tokio::test]
async fn brokered_socket_reaches_the_server_during_a_navigation() {
    let (port, accepted) = greeter();
    let h = harness(None, None).await;
    let tab = TabId(7);
    let connector = BrokeredConnector::new(Arc::clone(&h.client), tab);

    // No navigation in flight: refused before any dial.
    let err = connector.connect(&request(port, NAV)).await.unwrap_err();
    assert_eq!(err.kind, ConnectErrorKind::Denied, "{err}");
    assert_eq!(accepted.load(Ordering::SeqCst), 0);

    h.grants.open(tab, None, None);
    let stream = connector
        .connect(&request(port, NAV))
        .await
        .expect("brokered connect");
    let mut std_stream = stream.into_std().unwrap();
    std_stream.set_nonblocking(false).unwrap();
    let mut line = [0u8; 6];
    std_stream.read_exact(&mut line).unwrap();
    assert_eq!(&line, b"hello\n");
    assert_eq!(h.grants.remaining(tab), Some(NAVIGATION_CONNECT_BUDGET - 1));

    // Another tab of the same renderer has no grant.
    let other = BrokeredConnector::new(Arc::clone(&h.client), TabId(8));
    let err = other.connect(&request(port, NAV)).await.unwrap_err();
    assert_eq!(err.kind, ConnectErrorKind::Denied);

    // Completing the navigation closes the window again.
    h.grants.complete(tab);
    assert_eq!(
        connector
            .connect(&request(port, NAV))
            .await
            .unwrap_err()
            .kind,
        ConnectErrorKind::Denied
    );
    assert_eq!(accepted.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_navigation_cannot_exceed_its_connect_budget() {
    let (port, accepted) = greeter();
    let h = harness(None, None).await;
    let tab = TabId(1);
    let connector = BrokeredConnector::new(Arc::clone(&h.client), tab);
    h.grants.open(tab, None, None);
    for _ in 0..NAVIGATION_CONNECT_BUDGET {
        connector
            .connect(&request(port, NAV))
            .await
            .expect("within budget");
    }
    let err = connector.connect(&request(port, NAV)).await.unwrap_err();
    assert_eq!(err.kind, ConnectErrorKind::Denied);
    assert!(err.to_string().contains("budget"), "{err}");
    // The server thread counts each accept after the client's
    // connect returns; give it a moment to catch up.
    let want = NAVIGATION_CONNECT_BUDGET as usize;
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while accepted.load(Ordering::SeqCst) < want && std::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(
        accepted.load(Ordering::SeqCst),
        want,
        "exactly the budget was dialled"
    );
}

const DOCUMENT_PURPOSES: [ConnectPurpose; 2] = [
    ConnectPurpose::WebSocket,
    ConnectPurpose::Fetch { top_level: false },
];

/// Every destination in this suite is loopback, so a page the
/// browser dialled at a public address needs the user's permission.
#[tokio::test]
async fn a_public_page_reaches_loopback_only_with_permission() {
    for (purpose, answer) in [
        (DOCUMENT_PURPOSES[0], PromptAnswer::Allow),
        (DOCUMENT_PURPOSES[1], PromptAnswer::Allow),
        (DOCUMENT_PURPOSES[0], PromptAnswer::Block),
        (DOCUMENT_PURPOSES[1], PromptAnswer::Dismiss),
    ] {
        let (port, accepted) = greeter();
        let h = harness(None, None).await;
        h.grants.open(TabId(1), None, None);
        let public = "93.184.216.34".parse().unwrap();
        h.policy
            .initiator
            .record_navigation("app.example", 443, public);
        h.grants.complete(TabId(1));

        let connector = BrokeredConnector::new(Arc::clone(&h.client), TabId(1));
        let asking = tokio::spawn(async move { connector.connect(&request(port, purpose)).await });
        let prompt = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(prompt) = h.policy.local_network.current_prompt() {
                    return prompt;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the user is asked");
        assert_eq!(prompt.origin, "https://app.example:443");
        assert_eq!(prompt.permission, NetworkPermission::LoopbackNetwork);

        // The waiting question does not hold up the channel.
        let other = BrokeredConnector::new(Arc::clone(&h.client), TabId(2));
        let err = tokio::time::timeout(
            Duration::from_secs(5),
            other.connect(&request(port, purpose)),
        )
        .await
        .expect("channel is free")
        .unwrap_err();
        assert_eq!(err.kind, ConnectErrorKind::Denied, "no such tab");
        assert!(!asking.is_finished());
        assert_eq!(accepted.load(Ordering::SeqCst), 0, "nothing dialled yet");

        h.policy.local_network.answer(&prompt, answer);
        let result = asking.await.unwrap();
        if answer == PromptAnswer::Allow {
            result.expect("allowed");
        } else {
            let err = result.unwrap_err();
            assert_eq!(err.kind, ConnectErrorKind::LocalNetworkAccess);
            assert_eq!(accepted.load(Ordering::SeqCst), 0);
        }
    }
}

#[tokio::test]
async fn a_loopback_page_reaches_loopback_and_a_closed_tab_nothing() {
    let (port, _) = greeter();
    let h = harness(None, None).await;
    let connector = BrokeredConnector::new(Arc::clone(&h.client), TabId(1));
    for purpose in DOCUMENT_PURPOSES {
        let err = connector
            .connect(&request(port, purpose))
            .await
            .unwrap_err();
        assert_eq!(err.kind, ConnectErrorKind::Denied, "no document yet");
    }
    h.grants.open(TabId(1), None, None);
    connector.connect(&request(port, NAV)).await.unwrap();
    h.grants.complete(TabId(1));
    for purpose in DOCUMENT_PURPOSES {
        connector.connect(&request(port, purpose)).await.unwrap();
    }
    h.grants.revoke(TabId(1));
    for purpose in DOCUMENT_PURPOSES {
        assert!(connector.connect(&request(port, purpose)).await.is_err());
    }
}

/// A tab that leaves while its request is resolving must not raise a
/// question for the page it left.
#[tokio::test]
async fn a_tab_that_left_raises_no_question() {
    let (port, _) = greeter();
    let h = harness(None, None).await;
    h.grants.open(TabId(1), None, None);
    let public = "93.184.216.34".parse().unwrap();
    h.policy
        .initiator
        .record_navigation("app.example", 443, public);
    let connector = BrokeredConnector::new(Arc::clone(&h.client), TabId(1));
    let slow = ConnectRequest {
        host: "slow.test".to_string(),
        port,
        scheme: "wss".to_string(),
        purpose: ConnectPurpose::WebSocket,
    };
    let (result, ()) = tokio::join!(connector.connect(&slow), async {
        tokio::time::sleep(Duration::from_millis(100)).await;
        h.grants.revoke(TabId(1));
    });
    assert_eq!(result.unwrap_err().kind, ConnectErrorKind::Denied);
    assert_eq!(h.policy.local_network.current_prompt(), None);
}

/// The client's own deadline can drop a connect mid-exchange; the
/// late reply must not be taken for the next request's.
#[tokio::test]
async fn an_abandoned_connect_does_not_disturb_the_next() {
    let (port, _) = greeter();
    let h = harness(None, None).await;
    h.grants.open(TabId(1), None, None);
    let connector = BrokeredConnector::new(Arc::clone(&h.client), TabId(1));
    let slow = ConnectRequest {
        host: "slow.test".to_string(),
        port,
        scheme: "https".to_string(),
        purpose: NAV,
    };
    tokio::time::timeout(Duration::from_millis(50), connector.connect(&slow))
        .await
        .expect_err("abandoned while the browser resolves");
    let mut stream = connector.connect(&request(port, NAV)).await.unwrap();
    let mut greeting = [0u8; 1];
    tokio::io::AsyncReadExt::read_exact(&mut stream, &mut greeting)
        .await
        .unwrap();
}

/// A caller that abandons a cookie exchange (the
/// subresource loader's budget timeout does exactly
/// this) must not leave its reply queued for the next
/// request: the exchange runs in its own task and drains
/// the reply, so the following connect stays in step
/// (M3-56 round 2).
#[tokio::test]
async fn an_abandoned_cookie_query_does_not_disturb_the_next_connect() {
    let (port, _) = greeter();
    let h = harness(None, None).await;
    h.grants.open(TabId(1), None, None);
    let _ = tokio::time::timeout(
        Duration::ZERO,
        h.client
            .cookie_query(TabId(1), "https://app.example/", true, true),
    )
    .await;
    let connector = BrokeredConnector::new(Arc::clone(&h.client), TabId(1));
    let mut stream = connector.connect(&request(port, NAV)).await.unwrap();
    let mut greeting = [0u8; 1];
    tokio::io::AsyncReadExt::read_exact(&mut stream, &mut greeting)
        .await
        .unwrap();
}

#[tokio::test]
async fn egress_policy_applies_to_the_browser_resolved_set() {
    let (port, accepted) = greeter();
    let h = harness(Some(EgressPolicy::confined()), None).await;
    h.grants.open(TabId(1), None, None);
    let connector = BrokeredConnector::new(Arc::clone(&h.client), TabId(1));
    let err = connector.connect(&request(port, NAV)).await.unwrap_err();
    assert_eq!(err.kind, ConnectErrorKind::Denied);
    assert!(err.to_string().contains("egress"), "{err}");
    assert_eq!(accepted.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_wrong_token_closes_the_channel() {
    let (port, accepted) = greeter();
    let h = harness(None, Some("not-the-token")).await;
    h.grants.open(TabId(1), None, None);
    let served = tokio::time::timeout(Duration::from_secs(5), h.served)
        .await
        .expect("broker stops")
        .unwrap();
    assert!(served.is_err(), "wrong token is an error");
    let connector = BrokeredConnector::new(Arc::clone(&h.client), TabId(1));
    assert!(connector.connect(&request(port, NAV)).await.is_err());
    assert_eq!(accepted.load(Ordering::SeqCst), 0);
}

struct RuntimeDir(PathBuf);

impl Drop for RuntimeDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// End to end: the real renderer's fetch is decided by the
/// browser's broker policy (confined egress refuses loopback), so
/// the page never loads and the server is never contacted.
#[tokio::test]
async fn renderer_fetch_goes_through_the_browser_broker() {
    let (port, accepted) = greeter();
    let runtime = RuntimeDir(std::env::temp_dir().join(format!("srb-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(&runtime.0);
    std::fs::create_dir_all(&runtime.0).unwrap();
    let mut host = RendererHost::new(
        env!("CARGO_BIN_EXE_spiral-renderer"),
        &runtime.0,
        Vec::new(),
        None,
    )
    .unwrap();
    host.set_broker_egress_policy(Some(EgressPolicy::confined()));
    let url = format!("http://127.0.0.1:{port}/page");
    let site = format!("http://127.0.0.1:{port}");
    host.ensure_renderer(TabId(1), &url, (800.0, 600.0))
        .await
        .unwrap();
    let mut completed = None;
    for _ in 0..3 {
        let msg = tokio::time::timeout(Duration::from_secs(60), host.next_message(&site))
            .await
            .expect("renderer answers")
            .expect("channel open");
        match msg {
            IPCMessage::RendererToBrowser(RendererToBrowser::RendererReady { .. }) => {}
            IPCMessage::RendererToBrowser(RendererToBrowser::NavigateComplete {
                title, ..
            }) => {
                completed = Some(title);
                break;
            }
            other => panic!("expected no frame for a refused fetch, got {other:?}"),
        }
    }
    assert_eq!(
        completed.as_deref(),
        Some(""),
        "bare completion: the fetch failed"
    );
    assert_eq!(
        accepted.load(Ordering::SeqCst),
        0,
        "the renderer never dialled"
    );
    host.shutdown().await;
}
