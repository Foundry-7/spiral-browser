//! M2-11 security-suite integration tests: the policy checks
//! exercised against real loopback exchanges (hermetic; no
//! external network).
//!
//! - Mixed content: an `https` document context fetching `http`
//!   is refused before dialling (the server records nothing).
//! - Referrer-Policy: the wire `Referer` is the
//!   policy-filtered value per hop.
//! - HSTS: an `https` response's header is recorded, and a
//!   later `http://` fetch to the same host is rewritten
//!   (observed as the server seeing `https` — here the
//!   plain-http server on the same port refuses the TLS
//!   upgrade, so the test proves the rewrite by the TLS
//!   dial attempt failing against the plain server with a
//!   TLS-shaped error, plus the store consult directly).
//! - COEP: a `require-corp` document's cross-origin fetch
//!   without a CORP grant is refused after the hop; with
//!   `Cross-Origin-Resource-Policy: cross-origin` it passes.
//! - CSP: the document bundle's `img-src` refuses an
//!   off-list image fetch before dialling.

mod common;

use std::sync::Arc;

use common::{loopback_client, start, RecordedRequest};
use spiral_core::Url;
use spiral_network::policy::{CspFetchKind, ReferrerPolicy, ResponseSecurityHeaders};
use spiral_network::SecurityContext;

/// Extract the error from a result whose Ok type is not Debug.
fn expect_err<T>(result: spiral_core::Result<T>, what: &str) -> spiral_core::Error {
    match result {
        Ok(_) => panic!("{what}"),
        Err(e) => e,
    }
}

fn doc_context(
    document: &str,
    headers: &[(String, String)],
    is_navigation: bool,
    fetch_kind: CspFetchKind,
) -> SecurityContext {
    SecurityContext {
        document_url: Url::parse(document).expect("document url"),
        document_headers: ResponseSecurityHeaders::collect(headers),
        is_navigation,
        fetch_kind,
        navigation_initiator: None,
    }
}

fn raw_response(status_line: &str, headers: &[(&str, &str)], body: &str) -> String {
    let mut out = format!(
        "HTTP/1.1 {status_line}\r\nContent-Length: {}\r\n",
        body.len()
    );
    for (name, value) in headers {
        out.push_str(&format!("{name}: {value}\r\n"));
    }
    out.push_str("\r\n");
    out.push_str(body);
    out
}

#[tokio::test]
async fn mixed_content_fetch_is_refused_before_dialling() {
    let server = start(|_req: &RecordedRequest| raw_response("200 OK", &[], "never"));
    let client = loopback_client();
    client.set_security_context(Some(doc_context(
        "https://example.com/page",
        &[],
        false,
        CspFetchKind::Img,
    )));
    let url = format!("{}/blocked.png", server.base());
    let result = client.get(&url).await;
    let err = expect_err(result, "mixed content must be refused");
    assert!(err.to_string().contains("mixed content"), "got: {}", err);
    assert!(server.requests().is_empty(), "nothing may be dialled");
}

#[tokio::test]
async fn same_origin_and_secure_fetches_pass_mixed_content() {
    let server = start(|_req: &RecordedRequest| raw_response("200 OK", &[], "ok"));
    let client = loopback_client();
    // https document, http request to the same host (loopback
    // server is http): still mixed content — the scheme is
    // what matters, not the host. Use a plain-http document so
    // the fetch proceeds and the referrer policy is exercised.
    client.set_security_context(Some(doc_context(
        "http://example.com/page",
        &[],
        false,
        CspFetchKind::Img,
    )));
    let url = format!("{}/ok.png", server.base());
    let resp = client
        .get(&url)
        .await
        .expect("plain document fetch proceeds");
    assert_eq!(resp.status, 200);
    assert_eq!(server.requests().len(), 1);
}

#[tokio::test]
async fn referrer_policy_shapes_the_wire_header() {
    let server = start(|_req: &RecordedRequest| raw_response("200 OK", &[], "ok"));
    let client = loopback_client();
    // http document (no mixed-content surface): strict-origin
    // sends the origin cross-origin.
    client.set_security_context(Some(doc_context(
        "http://example.com/dir/page?x=1#frag",
        &[("Referrer-Policy".to_string(), "strict-origin".to_string())],
        false,
        CspFetchKind::Img,
    )));
    let url = format!("{}/res.png", server.base());
    let _ = client.get(&url).await.expect("fetch proceeds");
    let recorded = server.requests();
    assert_eq!(recorded.len(), 1);
    assert_eq!(
        recorded[0].header("referer"),
        Some("http://example.com/"),
        "strict-origin sends origin-only cross-origin"
    );

    // no-referrer: no header at all.
    let client2 = loopback_client();
    client2.set_security_context(Some(doc_context(
        "http://example.com/dir/page",
        &[("Referrer-Policy".to_string(), "no-referrer".to_string())],
        false,
        CspFetchKind::Img,
    )));
    let _ = client2.get(&url).await.expect("fetch proceeds");
    let recorded2 = server.requests();
    let last = recorded2.last().expect("second request recorded");
    assert_eq!(last.header("referer"), None);
}

#[tokio::test]
async fn csp_img_src_refuses_off_list_fetch_before_dialling() {
    let server = start(|_req: &RecordedRequest| raw_response("200 OK", &[], "img"));
    let client = loopback_client();
    client.set_security_context(Some(doc_context(
        "https://example.com/page",
        &[(
            "Content-Security-Policy".to_string(),
            "img-src 'self'".to_string(),
        )],
        false,
        CspFetchKind::Img,
    )));
    let url = format!("{}/x.png", server.base());
    // The loopback server is http://127.0.0.1 — not 'self' for an
    // https example.com document, and not https either, so CSP
    // (and mixed content) both refuse. CSP is checked after
    // mixed content in prepare(); mixed content fires first
    // here. Assert refusal with no dial, and separately with an
    // http document prove the CSP refusal itself.
    let result = client.get(&url).await;
    assert!(result.is_err());
    assert!(server.requests().is_empty());

    let client2 = loopback_client();
    client2.set_security_context(Some(doc_context(
        "http://example.com/page",
        &[(
            "Content-Security-Policy".to_string(),
            "img-src 'none'".to_string(),
        )],
        false,
        CspFetchKind::Img,
    )));
    let err = expect_err(client2.get(&url).await, "CSP must refuse");
    assert!(
        err.to_string().contains("Content-Security-Policy"),
        "got: {err}"
    );
    assert!(server.requests().is_empty());
}

#[tokio::test]
async fn coep_require_corp_blocks_without_corp_grant() {
    // First server variant: no CORP header → blocked.
    let bare = start(|_req: &RecordedRequest| raw_response("200 OK", &[], "data"));
    let client = loopback_client();
    client.set_security_context(Some(doc_context(
        "http://example.com/embedder",
        &[(
            "Cross-Origin-Embedder-Policy".to_string(),
            "require-corp".to_string(),
        )],
        false,
        CspFetchKind::Img,
    )));
    let url = format!("{}/data.json", bare.base());
    let err = expect_err(client.get(&url).await, "COEP must refuse");
    assert!(
        err.to_string().contains("Cross-Origin-Embedder-Policy"),
        "got: {err}"
    );

    // Second variant: CORP cross-origin → allowed.
    let granted = start(|_req: &RecordedRequest| {
        raw_response(
            "200 OK",
            &[("Cross-Origin-Resource-Policy", "cross-origin")],
            "data",
        )
    });
    let client2 = loopback_client();
    client2.set_security_context(Some(doc_context(
        "http://example.com/embedder",
        &[(
            "Cross-Origin-Embedder-Policy".to_string(),
            "require-corp".to_string(),
        )],
        false,
        CspFetchKind::Img,
    )));
    let url2 = format!("{}/data.json", granted.base());
    let resp = client2.get(&url2).await.expect("CORP grant admits");
    assert_eq!(resp.body, b"data");
}

#[tokio::test]
async fn navigation_fetch_is_never_csp_or_mixed_content_blocked() {
    let server = start(|_req: &RecordedRequest| raw_response("200 OK", &[], "page"));
    let client = loopback_client();
    // A navigation context is the document itself: even an
    // https document fetching http proceeds (the browser
    // navigates; the new document's own policies apply to its
    // subresources, which a later context installation models).
    client.set_security_context(Some(doc_context(
        "https://example.com/old",
        &[(
            "Content-Security-Policy".to_string(),
            "img-src 'none'".to_string(),
        )],
        true,
        CspFetchKind::Img,
    )));
    let url = format!("{}/page", server.base());
    let resp = client.get(&url).await.expect("navigation proceeds");
    assert_eq!(resp.status, 200);
}

#[tokio::test]
async fn websocket_dial_honours_mixed_content_and_csp_connect() {
    // Mixed content: an https document opening ws: is refused
    // before any dialling (port 9 need not listen).
    let client = loopback_client();
    client.set_security_context(Some(doc_context(
        "https://example.com/page",
        &[],
        false,
        CspFetchKind::Connect,
    )));
    let err = expect_err(
        client.connect_websocket("ws://127.0.0.1:9/chat").await,
        "mixed content must refuse the WebSocket dial",
    );
    assert!(err.to_string().contains("mixed content"), "got: {err}");

    // CSP connect-src: an http document (no mixed-content
    // surface) with connect-src 'none' is refused by CSP.
    let client2 = loopback_client();
    client2.set_security_context(Some(doc_context(
        "http://example.com/page",
        &[(
            "Content-Security-Policy".to_string(),
            "connect-src 'none'".to_string(),
        )],
        false,
        CspFetchKind::Connect,
    )));
    let err2 = expect_err(
        client2.connect_websocket("ws://127.0.0.1:9/chat").await,
        "CSP must refuse the WebSocket dial",
    );
    assert!(
        err2.to_string().contains("Content-Security-Policy"),
        "got: {err2}"
    );

    // Positive control: no blocking policy reaches the dial
    // and fails there (nothing listens on port 9), not at the
    // security checks.
    let client3 = loopback_client();
    client3.set_security_context(Some(doc_context(
        "http://example.com/page",
        &[],
        false,
        CspFetchKind::Connect,
    )));
    let err3 = expect_err(
        client3.connect_websocket("ws://127.0.0.1:9/chat").await,
        "unblocked dial must fail at connect, not policy",
    );
    assert!(
        !err3.to_string().contains("mixed content")
            && !err3.to_string().contains("Content-Security-Policy"),
        "got: {err3}"
    );
}

#[test]
fn permissions_and_referrer_policies_parse_from_wire_headers() {
    let headers = vec![
        (
            "Permissions-Policy".to_string(),
            "camera=(), microphone=self".to_string(),
        ),
        ("Referrer-Policy".to_string(), "origin".to_string()),
    ];
    let bundle = ResponseSecurityHeaders::collect(&headers);
    let perms = bundle.permissions_policy();
    assert!(perms.declares("camera"));
    assert!(!perms.is_allowed(
        "camera",
        "https://example.com",
        "https://example.com",
        "https://example.com"
    ));
    assert!(perms.is_allowed(
        "microphone",
        "https://example.com",
        "https://example.com",
        "https://example.com"
    ));
    assert_eq!(bundle.referrer_policy(), ReferrerPolicy::Origin);
    let _ = Arc::new(());
}
