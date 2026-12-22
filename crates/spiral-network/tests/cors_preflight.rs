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
async fn preflight_error_status_blocks_actual_request() {
    // M3-07 review round 1: a 500 preflight response carrying
    // allow headers must not authorise the actual request.
    let server = start(|req: &RecordedRequest| {
        if req.method == "OPTIONS" {
            raw_response(
                "500 Internal Server Error",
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
    });
    let client = loopback_client();
    client.set_security_context(Some(doc_context("http://example.com/page")));

    let url = format!("{}/resource", server.base());
    let err = match client.request("PUT", &url, b"payload").await {
        Ok(_) => panic!("500 preflight must fail the fetch"),
        Err(e) => e,
    };
    assert!(
        err.to_string().contains("CORS preflight refused"),
        "got: {err}"
    );
    assert!(err.to_string().contains("status 500"), "got: {err}");
    let recorded = server.requests();
    assert_eq!(
        recorded.len(),
        1,
        "only the preflight arrived: {recorded:?}"
    );
    assert_eq!(recorded[0].method, "OPTIONS");
}

#[tokio::test]
async fn missing_allow_headers_blocks_actual_request() {
    // M3-07 review round 1: `request()` sends a non-safelisted
    // Content-Type, so a preflight answer without
    // Access-Control-Allow-Headers must refuse.
    let server = start(|req: &RecordedRequest| {
        if req.method == "OPTIONS" {
            raw_response(
                "204 No Content",
                &[
                    ("Access-Control-Allow-Origin", "http://example.com"),
                    ("Access-Control-Allow-Methods", "PUT"),
                ],
                "",
            )
        } else {
            raw_response("200 OK", &[], "actual-ok")
        }
    });
    let client = loopback_client();
    client.set_security_context(Some(doc_context("http://example.com/page")));

    let url = format!("{}/resource", server.base());
    let err = match client.request("PUT", &url, b"payload").await {
        Ok(_) => panic!("uncovered content-type must fail the fetch"),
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

/// Server for the credentialed cases: sets a CHIPS cookie the
/// client will send on the PUT (making the fetch credentialed),
/// and answers preflights with `allow_credentials` controlling
/// the `Access-Control-Allow-Credentials` grant.
fn credentialed_server(allow_credentials: bool) -> common::TestServer {
    start(move |req: &RecordedRequest| {
        if req.method == "OPTIONS" {
            let mut headers = vec![
                ("Access-Control-Allow-Origin", "http://example.com"),
                ("Access-Control-Allow-Methods", "PUT"),
                ("Access-Control-Allow-Headers", "content-type"),
            ];
            if allow_credentials {
                headers.push(("Access-Control-Allow-Credentials", "true"));
            }
            raw_response("204 No Content", &headers, "")
        } else if req.path == "/set-chip" {
            "HTTP/1.1 200 OK\r\nSet-Cookie: chip=1; Path=/; Secure; Partitioned; SameSite=None\r\nContent-Length: 2\r\n\r\nok"
                .to_string()
        } else {
            raw_response("200 OK", &[], "actual-ok")
        }
    })
}

#[tokio::test]
async fn credentialed_without_allow_credentials_blocks_actual() {
    // M3-07 review round 1: with a cookie to send, a preflight
    // lacking Access-Control-Allow-Credentials: true refuses.
    let server = credentialed_server(false);
    let client = loopback_client();
    client.set_security_context(Some(doc_context("http://example.com/page")));

    client
        .get(&format!("{}/set-chip", server.base()))
        .await
        .expect("chip cookie stored");
    assert_eq!(client.cookie_count(), 1);

    let url = format!("{}/resource", server.base());
    let err = match client.request("PUT", &url, b"payload").await {
        Ok(_) => panic!("credentialed preflight without grant must fail"),
        Err(e) => e,
    };
    assert!(
        err.to_string().contains("CORS preflight refused"),
        "got: {err}"
    );
    let recorded = server.requests();
    assert_eq!(
        recorded.iter().filter(|r| r.method == "PUT").count(),
        0,
        "actual PUT must never arrive: {recorded:?}"
    );
}

#[tokio::test]
async fn credentialed_with_allow_credentials_proceeds() {
    let server = credentialed_server(true);
    let client = loopback_client();
    client.set_security_context(Some(doc_context("http://example.com/page")));

    client
        .get(&format!("{}/set-chip", server.base()))
        .await
        .expect("chip cookie stored");
    assert_eq!(client.cookie_count(), 1);

    let url = format!("{}/resource", server.base());
    let response = client
        .request("PUT", &url, b"payload")
        .await
        .expect("grant authorises the credentialed PUT");
    assert_eq!(response.status, 200);
    let recorded = server.requests();
    assert_eq!(recorded[1].method, "OPTIONS");
    assert_eq!(recorded[2].method, "PUT");
    // The actual request carries the cookie (credentialed).
    assert_eq!(recorded[2].header("cookie"), Some("chip=1"));
}

#[tokio::test]
async fn form_context_never_preflights() {
    // Critical-review round 1: a form submission (fetch_kind
    // Form, the renderer's agent_submit_post shape) is a
    // navigation in this client model and must never draw a
    // preflight, even cross-origin with the octet-stream
    // content type `post` sends. Ordinary form endpoints do
    // not answer OPTIONS with CORS grants.
    let server = start(|req: &RecordedRequest| {
        let _ = req;
        raw_response("200 OK", &[], "posted")
    });
    let client = loopback_client();
    let mut context = doc_context("http://example.com/page");
    context.fetch_kind = CspFetchKind::Form;
    client.set_security_context(Some(context));

    let url = format!("{}/submit", server.base());
    let response = client
        .post(&url, b"a=1&b=2")
        .await
        .expect("form POST proceeds without preflight");
    assert_eq!(response.status, 200);
    assert_eq!(response.body, b"posted");

    let recorded = server.requests();
    assert_eq!(recorded.len(), 1, "no OPTIONS may be sent: {recorded:?}");
    assert_eq!(recorded[0].method, "POST");
}

#[tokio::test]
async fn opaque_origin_context_preflights_with_null_origin() {
    // Bot round-2 non-blocker: an opaque (`data:`) document
    // origin serialises as `null` and must preflight as
    // `Origin: null`, refused without a matching grant —
    // never skip the gate.
    let server = start(|req: &RecordedRequest| {
        if req.method == "OPTIONS" {
            raw_response("204 No Content", &[], "")
        } else {
            raw_response("200 OK", &[], "actual-ok")
        }
    });
    let client = loopback_client();
    client.set_security_context(Some(doc_context("data:text/html,<p>hi</p>")));

    let url = format!("{}/resource", server.base());
    let err = match client.request("PUT", &url, b"payload").await {
        Ok(_) => panic!("opaque-origin preflight without grant must fail"),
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
    assert_eq!(recorded[0].header("origin"), Some("null"));
}

#[tokio::test]
async fn redirect_dropping_body_also_drops_content_type() {
    // Critical-review round 1: a 302 POST→GET redirect drops
    // the body; the follow-up GET must not carry the old
    // request's octet-stream Content-Type into a cross-origin
    // hop, where it would read as non-simple and draw a
    // preflight the target never answers.
    let target = start(|_req: &RecordedRequest| raw_response("200 OK", &[], "final-ok"));
    let target_base = target.base();
    let origin_server = start(move |req: &RecordedRequest| {
        if req.method == "OPTIONS" {
            raw_response(
                "204 No Content",
                &[
                    ("Access-Control-Allow-Origin", "http://example.com"),
                    ("Access-Control-Allow-Methods", "POST"),
                    ("Access-Control-Allow-Headers", "content-type"),
                ],
                "",
            )
        } else {
            raw_response(
                "302 Found",
                &[("Location", &format!("{target_base}/final"))],
                "",
            )
        }
    });
    let client = loopback_client();
    client.set_security_context(Some(doc_context("http://example.com/page")));

    let url = format!("{}/submit", origin_server.base());
    let response = client
        .post(&url, b"payload")
        .await
        .expect("redirected GET proceeds without a second preflight");
    assert_eq!(response.status, 200);
    assert_eq!(response.body, b"final-ok");

    // The second origin saw exactly one request: a GET with no
    // Content-Type (hence simple, hence no OPTIONS before it).
    let target_requests = target.requests();
    assert_eq!(target_requests.len(), 1, "{target_requests:?}");
    assert_eq!(target_requests[0].method, "GET");
    assert_eq!(target_requests[0].header("content-type"), None);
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
