//! Integration tests for the filter-hook integration (packet 1.6.4).
//!
//! These tests live in `tests/` so they compile as separate binaries
//! that consume the `spiral_network` public surface — the audit's
//! "external consumer" signal. They construct a real
//! `spiral_filter::Filter` and install it on a `Client` via
//! `set_filter`.
//!
//! **M1-03:** the request path is real. Blocked URLs are stopped by
//! the filter before any dialling; allowed URLs go to a hermetic
//! loopback server bound to `127.0.0.1` on an ephemeral port. No
//! external network is touched.

use std::io::{Read, Write};
use std::net::{IpAddr, TcpListener};

use spiral_filter::{Filter, FilterHook, Party};
use spiral_net::{DnsResolver, Resolver};
use spiral_network::Client;

struct FixedResolver(pub IpAddr);

impl Resolver for FixedResolver {
    fn resolve(
        &self,
        _domain: &str,
    ) -> impl std::future::Future<Output = spiral_core::Result<Vec<IpAddr>>> + Send {
        let ip = self.0;
        async move { Ok(vec![ip]) }
    }
}

/// One-shot loopback HTTP server (see `tests/http_client.rs`).
fn spawn_server(response: &'static str) -> u16 {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind loopback server");
    let port = listener.local_addr().expect("local addr").port();
    std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let mut buf = [0u8; 8192];
            let _ = stream.read(&mut buf);
            let _ = stream.write_all(response.as_bytes());
            let _ = stream.flush();
        }
    });
    port
}

fn ok_response() -> &'static str {
    "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"
}

fn client() -> Client<FixedResolver> {
    Client::new(FixedResolver(IpAddr::from([127, 0, 0, 1])))
}

#[tokio::test]
async fn no_filter_installed_get_still_succeeds() {
    let port = spawn_server(ok_response());
    let url = format!("http://127.0.0.1:{port}/");
    let client = client();
    assert_eq!(client.filter_policy_name(), "none");
    let response = client
        .get(&url)
        .await
        .expect("no filter -> request goes through");
    assert_eq!(response.status, 200);
}

#[tokio::test]
async fn filter_installed_blocks_known_tracker() {
    let mut client = client();
    client.set_filter(Some(Box::new(Filter::with_default_policy())));
    assert_eq!(client.filter_policy_name(), "worst-offenders");

    let result = client.get("http://doubleclick.net/ad").await;
    let msg = match result {
        Ok(_) => panic!("tracker must be blocked"),
        Err(e) => e.to_string(),
    };
    assert!(
        msg.contains("blocked by filter"),
        "error must mention the filter, got: {msg}"
    );
}

#[tokio::test]
async fn filter_installed_allows_unknown_host() {
    let port = spawn_server(ok_response());
    let mut client = client();
    client.set_filter(Some(Box::new(Filter::with_default_policy())));

    let url = format!("http://127.0.0.1:{port}/");
    let response = client
        .get(&url)
        .await
        .expect("non-tracker host goes through");
    assert_eq!(response.status, 200);
}

#[tokio::test]
async fn filter_blocks_post_too() {
    let mut client = client();
    client.set_filter(Some(Box::new(Filter::with_default_policy())));

    let result = client.post("http://googlesyndication.com/x", b"{}").await;
    assert!(result.is_err(), "POST to tracker must be blocked");
    let msg = result.err().unwrap().to_string();
    assert!(msg.contains("blocked by filter"), "got: {msg}");
}

#[tokio::test]
async fn setting_filter_to_none_restores_no_op_path() {
    let mut client = client();
    client.set_filter(Some(Box::new(Filter::with_default_policy())));
    assert_eq!(client.filter_policy_name(), "worst-offenders");
    assert!(client.get("http://doubleclick.net/").await.is_err());

    client.set_filter(None);
    assert_eq!(client.filter_policy_name(), "none");
    // With the filter removed the request reaches the wire. The
    // fixed resolver points every host at loopback, so serve the
    // response there and assert the real 200.
    let port = spawn_server(ok_response());
    let url = format!("http://127.0.0.1:{port}/");
    let response = client
        .get(&url)
        .await
        .expect("filter removed -> request goes through");
    assert_eq!(response.status, 200);
}

#[tokio::test]
async fn filter_blocks_canonicalised_host_spellings() {
    // Regression (PR #35 review): the filter used to see the
    // raw input, whose host its splitter read differently
    // from the host `Url` canonicalised and dialled. The
    // client now filters on the canonical serialisation, so
    // the default worst-offenders policy still blocks a known
    // tracker host however it is spelled.
    let mut client = client();
    client.set_filter(Some(Box::new(Filter::with_default_policy())));

    for url in [
        // Backslash ends the authority for `Url`; the raw
        // splitter took `example.com` (after the `@`) as host.
        "http://doubleclick.net\\@example.com/",
        // Percent-encoded dot: raw host `doubleclick%2enet`.
        "http://doubleclick%2Enet/",
        // Tab inside the host: stripped by URL preprocessing.
        "http://doubleclick.net\t/",
    ] {
        let result = client.get(url).await;
        let msg = match result {
            Ok(_) => panic!("tracker spelling must be blocked: {url:?}"),
            Err(e) => e.to_string(),
        };
        assert!(
            msg.contains("blocked by filter"),
            "spelling {url:?} must be blocked by the filter, got: {msg}"
        );
    }

    // POST takes the same parse-then-filter path.
    let result = client.post("http://doubleclick%2Enet/x", b"{}").await;
    let msg = match result {
        Ok(_) => panic!("POST spelling must be blocked"),
        Err(e) => e.to_string(),
    };
    assert!(
        msg.contains("blocked by filter"),
        "POST must be blocked by the filter, got: {msg}"
    );
}

#[tokio::test]
async fn filter_consulted_before_dns() {
    let mut client = client();
    client.set_filter(Some(Box::new(Filter::with_default_policy())));

    let result = client.get("http://doubleclick.net/x").await;
    let msg = match result {
        Ok(_) => panic!("must be blocked"),
        Err(e) => e.to_string(),
    };
    assert!(msg.contains("blocked by filter"), "got: {msg}");
}

#[tokio::test]
async fn custom_filter_hook_can_be_installed() {
    struct AlwaysBlock;
    impl FilterHook for AlwaysBlock {
        fn should_block(&self, _url: &str, _party: Party) -> spiral_filter::Decision {
            spiral_filter::Decision::Block {
                rule_id: 0,
                reason: "always block".to_string(),
            }
        }
        fn policy_name(&self) -> &str {
            "always-block"
        }
    }

    let mut client = client();
    client.set_filter(Some(Box::new(AlwaysBlock)));
    assert_eq!(client.filter_policy_name(), "always-block");
    assert!(client.get("http://127.0.0.1/").await.is_err());
}

#[tokio::test]
async fn filter_accessor_returns_installed_hook() {
    let mut client = client();
    assert!(client.filter().is_none(), "no filter at construction");
    client.set_filter(Some(Box::new(Filter::with_default_policy())));
    assert!(client.filter().is_some());
    assert_eq!(client.filter().unwrap().policy_name(), "worst-offenders");
}

#[tokio::test]
async fn decision_block_carries_rule_id() {
    let mut client = client();
    client.set_filter(Some(Box::new(Filter::with_default_policy())));

    let err = client.get("http://doubleclick.net/").await;
    let msg = match err {
        Ok(_) => panic!("tracker must be blocked"),
        Err(e) => e.to_string(),
    };
    assert!(
        msg.contains("rule_id="),
        "error must carry rule_id, got: {msg}"
    );
}

// Keep `DnsResolver` in scope as the generic-bound compile check for
// the production resolver type, alongside the fixed test resolver.
#[allow(dead_code)]
fn _check_dns_resolver_takes_generic_bound() -> Client<DnsResolver> {
    Client::new(DnsResolver::new())
}
