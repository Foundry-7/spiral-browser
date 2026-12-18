//! M2-10 integration tests: egress confinement through the
//! client (URL check, resolved-address check, per-redirect-hop
//! re-check implicitly covered by the redirect suite).

mod common;

use common::{loopback_client, ok, start};
use spiral_core::Url;
use spiral_net::egress_policy::{classify_address, host_matches, AddressClass, EgressDeny};
use spiral_net::EgressPolicy;

#[tokio::test]
async fn confined_policy_blocks_loopback_dial() {
    let server = start(|_| ok("x"));
    let mut client = loopback_client();
    client.set_egress_policy(Some(EgressPolicy::confined()));
    assert!(client.egress_policy().is_some());
    let result = client.get(&format!("{}/", server.base())).await;
    let msg = result
        .err()
        .expect("confined egress must refuse")
        .to_string();
    assert!(msg.contains("egress denied"), "got: {msg}");
    assert!(server.requests().is_empty(), "nothing reached the server");
}

#[tokio::test]
async fn confined_with_loopback_allowed_passes() {
    let server = start(|_| ok("x"));
    let mut client = loopback_client();
    client.set_egress_policy(Some(EgressPolicy::confined().with_loopback_allowed(true)));
    let response = client
        .get(&format!("{}/", server.base()))
        .await
        .expect("loopback explicitly allowed");
    assert_eq!(response.body, b"x");
}

#[tokio::test]
async fn confined_policy_blocks_cloud_metadata_literal() {
    let mut client = loopback_client();
    client.set_egress_policy(Some(EgressPolicy::confined()));
    // Refused at URL-check time (literal link-local host), before
    // any dialling — the fixed resolver is never consulted for a
    // connection.
    let result = client.get("http://169.254.169.254/latest/meta-data/").await;
    let msg = result.err().expect("metadata must be refused").to_string();
    assert!(msg.contains("egress denied"), "got: {msg}");
    assert!(msg.contains("LinkLocal"), "got: {msg}");
}

#[tokio::test]
async fn allowlist_policy_restricts_hosts() {
    let server = start(|_| ok("x"));
    let mut client = loopback_client();
    client.set_egress_policy(Some(
        EgressPolicy::confined()
            .with_loopback_allowed(true)
            .with_allowed_hosts(["example.com"]),
    ));
    // The loopback server's host (127.0.0.1) is not allow-listed.
    let result = client.get(&format!("{}/", server.base())).await;
    let msg = result
        .err()
        .expect("non-allowlisted host refused")
        .to_string();
    assert!(msg.contains("egress denied"), "got: {msg}");
}

#[tokio::test]
async fn removing_policy_restores_dialling() {
    let server = start(|_| ok("x"));
    let mut client = loopback_client();
    client.set_egress_policy(Some(EgressPolicy::confined()));
    assert!(client.get(&format!("{}/", server.base())).await.is_err());
    client.set_egress_policy(None);
    assert!(client.egress_policy().is_none());
    let response = client
        .get(&format!("{}/", server.base()))
        .await
        .expect("policy removed");
    assert_eq!(response.body, b"x");
}

/// Consumer-level surface check: `spiral-network` is
/// `spiral-net`'s real caller for the egress policy, so the
/// policy vocabulary (classes, deny reasons, host patterns) is
/// exercised here as well as in `spiral-net`'s own tests.
#[test]
fn egress_vocabulary_from_consumer_crate() {
    assert_eq!(
        classify_address("169.254.169.254".parse().expect("ip")),
        AddressClass::LinkLocal
    );
    assert_eq!(
        classify_address("127.0.0.1".parse().expect("ip")),
        AddressClass::Loopback
    );
    assert!(host_matches("*.example.com", "a.example.com"));
    assert!(!host_matches("*.example.com", "example.com"));

    let policy = EgressPolicy::confined();
    let url = Url::parse("http://169.254.169.254/").expect("url");
    match policy.check_url(&url) {
        Err(EgressDeny::AddressDenied {
            class: AddressClass::LinkLocal,
            ..
        }) => {}
        other => panic!("expected link-local denial, got {other:?}"),
    }
    assert!(policy.allows_scheme("https"));
    assert!(!policy.allows_loopback());
}
