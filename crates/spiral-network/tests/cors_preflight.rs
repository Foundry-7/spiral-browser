//! M3-07 integration tests: automatic CORS preflight in
//! `spiral_network::Client` once a requester (security)
//! context exists. Loopback-only; the shared test server
//! records every request, so preflight ordering and absence
//! are directly observable.

mod common;

use common::{loopback_client, start, RecordedRequest};
use spiral_core::Url;
use spiral_network::policy::{CspFetchKind, ResponseSecurityHeaders};
use spiral_network::SecurityContext;

fn doc_context(document: &str) -> SecurityContext {
    SecurityContext {
        document_url: Url::parse(document).expect("document url"),
        document_headers: ResponseSecurityHeaders::default(),
        is_navigation: false,
        fetch_kind: CspFetchKind::Connect,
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

/// A server authorising PUT preflights from
/// `http://example.com` and answering the actual request.
fn authorising_server() -> common::TestServer {
    start(|req: &RecordedRequest| {
        if req.method == "OPTIONS" {
            raw_response(
                "204 No Content",
                &[
                    ("Access-Control-Allow-Origin", "http://example.com"),
                    ("Access-Control-Allow-Methods", "PUT"),
                    ("Access-Control-Allow-Headers", "content-type"),
                ],
                "",
            )
        } else {
            raw_response("200 OK", &[], "actual-ok")
        }
    })
}

#[tokio::test]
async fn cross_origin_non_simple_fetch_preflights_first() {
    let server = authorising_server();
    let client = loopback_client();
    client.set_security_context(Some(doc_context("http://example.com/page")));

    let url = format!("{}/resource", server.base());
    let response = client
        .request("PUT", &url, b"payload")
        .await
        .expect("preflight authorises, actual request proceeds");
    assert_eq!(response.status, 200);
    assert_eq!(response.body, b"actual-ok");

    let recorded = server.requests();
    assert_eq!(recorded.len(), 2, "preflight then actual: {recorded:?}");
    let preflight = &recorded[0];
    assert_eq!(preflight.method, "OPTIONS");
    assert_eq!(
        preflight.header("origin"),
        Some("http://example.com"),
        "preflight carries the document origin"
    );
    assert_eq!(
        preflight.header("access-control-request-method"),
        Some("PUT")
    );
    // `application/octet-stream` (what `request` sends) is not
    // a safelisted content type, so it is named in ACRH.
    assert_eq!(
        preflight.header("access-control-request-headers"),
        Some("content-type")
    );
    assert_eq!(recorded[1].method, "PUT");
    assert_eq!(recorded[1].body, b"payload");
}

#[tokio::test]
async fn refused_preflight_blocks_the_actual_request() {
    // No CORS headers on the OPTIONS response: the actual PUT
    // must never be sent.
    let server = start(|req: &RecordedRequest| {
        if req.method == "OPTIONS" {
            raw_response("200 OK", &[], "")
        } else {
            raw_response("200 OK", &[], "actual-ok")
        }
    });
    let client = loopback_client();
    client.set_security_context(Some(doc_context("http://example.com/page")));

    let url = format!("{}/resource", server.base());
    let err = match client.request("PUT", &url, b"payload").await {
        Ok(_) => panic!("refused preflight must fail the fetch"),
        Err(e) => e,
    };
    assert!(
        err.to_string().contains("CORS preflight refused"),
        "got: {err}"
    );

    let recorded = server.requests();
    assert_eq!(
        recorded.len(),
        1,
        "only the preflight arrived: {recorded:?}"
    );
    assert_eq!(recorded[0].method, "OPTIONS");
}

#[tokio::test]
async fn simple_cross_origin_fetch_skips_preflight() {
    let server = authorising_server();
    let client = loopback_client();
    client.set_security_context(Some(doc_context("http://example.com/page")));

    let url = format!("{}/simple", server.base());
    let response = client.get(&url).await.expect("simple GET proceeds");
    assert_eq!(response.status, 200);

    let recorded = server.requests();
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0].method, "GET");
}

#[tokio::test]
async fn same_origin_non_simple_fetch_skips_preflight() {
    let server = authorising_server();
    let client = loopback_client();
    // Document on the loopback origin itself (the test
    // server's origin): PUT is same-origin, never preflighted.
    client.set_security_context(Some(doc_context(&format!("{}/page", server.base()))));

    let url = format!("{}/resource", server.base());
    let response = client
        .request("PUT", &url, b"payload")
        .await
        .expect("same-origin PUT proceeds without preflight");
    assert_eq!(response.status, 200);

    let recorded = server.requests();
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0].method, "PUT");
}

#[tokio::test]
async fn navigation_context_never_preflights() {
    let server = authorising_server();
    let client = loopback_client();
    let mut context = doc_context("http://example.com/page");
    context.is_navigation = true;
    client.set_security_context(Some(context));

    let url = format!("{}/resource", server.base());
    let response = client
        .request("PUT", &url, b"payload")
        .await
        .expect("navigation fetch proceeds without preflight");
    assert_eq!(response.status, 200);

    let recorded = server.requests();
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0].method, "PUT");
}
