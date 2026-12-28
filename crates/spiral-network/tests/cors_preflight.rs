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
/// `http://example.com` and answering the actual request (with
/// the actual-response grant the M3-47 CORS check demands).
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
            raw_response(
                "200 OK",
                &[("Access-Control-Allow-Origin", "http://example.com")],
                "actual-ok",
            )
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
    // M3-47: the actual request carries Origin too.
    assert_eq!(
        recorded[1].header("origin"),
        Some("http://example.com"),
        "actual request carries the document origin"
    );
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
    // M3-47: a CORS-mode simple request carries Origin even
    // though it skips the preflight.
    assert_eq!(
        recorded[0].header("origin"),
        Some("http://example.com"),
        "simple CORS-mode GET carries Origin"
    );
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
            "HTTP/1.1 200 OK\r\nAccess-Control-Allow-Origin: http://example.com\r\nSet-Cookie: chip=1; Path=/; Secure; Partitioned; SameSite=None\r\nContent-Length: 2\r\n\r\nok"
                .to_string()
        } else {
            raw_response(
                "200 OK",
                &[
                    ("Access-Control-Allow-Origin", "http://example.com"),
                    ("Access-Control-Allow-Credentials", "true"),
                ],
                "actual-ok",
            )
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
    // M3-47: a form POST is a POST request, so it carries
    // Origin like browsers send (no preflight, no
    // actual-response check — it stays a no-cors navigation).
    assert_eq!(
        recorded[0].header("origin"),
        Some("http://example.com"),
        "form POST carries Origin"
    );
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
    // The redirect crosses origin, so the final hop's
    // effective origin is opaque (`null`, M3-47) and its
    // response must grant exactly that. The 302 itself is
    // CORS-checked at its own hop too (PR #194 review round)
    // and grants the document origin.
    let target = start(|_req: &RecordedRequest| {
        raw_response(
            "200 OK",
            &[("Access-Control-Allow-Origin", "null")],
            "final-ok",
        )
    });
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
                &[
                    ("Access-Control-Allow-Origin", "http://example.com"),
                    ("Location", &format!("{target_base}/final")),
                ],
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
    // M3-47: navigations keep carrying no Origin.
    assert_eq!(recorded[0].header("origin"), None);
}

// --- M3-47: preflight cache, actual-request Origin, actual-response check ---

/// A server whose preflights advertise `max_age` and whose
/// actual responses grant `http://example.com`.
fn caching_server(max_age: &str) -> common::TestServer {
    let max_age = max_age.to_string();
    start(move |req: &RecordedRequest| {
        if req.method == "OPTIONS" {
            raw_response(
                "204 No Content",
                &[
                    ("Access-Control-Allow-Origin", "http://example.com"),
                    ("Access-Control-Allow-Methods", "PUT"),
                    ("Access-Control-Allow-Headers", "content-type"),
                    ("Access-Control-Max-Age", &max_age),
                ],
                "",
            )
        } else {
            raw_response(
                "200 OK",
                &[("Access-Control-Allow-Origin", "http://example.com")],
                "actual-ok",
            )
        }
    })
}

#[tokio::test]
async fn successful_preflight_is_cached_within_max_age() {
    let server = caching_server("600");
    let client = loopback_client();
    client.set_security_context(Some(doc_context("http://example.com/page")));

    let url = format!("{}/resource", server.base());
    for _ in 0..2 {
        let response = client
            .request("PUT", &url, b"payload")
            .await
            .expect("authorised PUT proceeds");
        assert_eq!(response.status, 200);
    }

    let recorded = server.requests();
    assert_eq!(
        recorded.iter().filter(|r| r.method == "OPTIONS").count(),
        1,
        "second identical fetch reuses the cached grant: {recorded:?}"
    );
    assert_eq!(
        recorded.iter().filter(|r| r.method == "PUT").count(),
        2,
        "both actual requests arrive: {recorded:?}"
    );
}

#[tokio::test]
async fn preflight_cache_misses_for_a_different_url() {
    let server = caching_server("600");
    let client = loopback_client();
    client.set_security_context(Some(doc_context("http://example.com/page")));

    client
        .request("PUT", &format!("{}/one", server.base()), b"payload")
        .await
        .expect("first PUT");
    client
        .request("PUT", &format!("{}/two", server.base()), b"payload")
        .await
        .expect("second PUT, different URL");

    let recorded = server.requests();
    assert_eq!(
        recorded.iter().filter(|r| r.method == "OPTIONS").count(),
        2,
        "the cache key includes the URL: {recorded:?}"
    );
}

/// A server authorising PUT and DELETE preflights from
/// `http://example.com` with a long max-age, so cache-key
/// dimension misses are observable as repeat wire preflights.
fn multi_method_caching_server() -> common::TestServer {
    start(|req: &RecordedRequest| {
        if req.method == "OPTIONS" {
            raw_response(
                "204 No Content",
                &[
                    ("Access-Control-Allow-Origin", "http://example.com"),
                    ("Access-Control-Allow-Methods", "PUT, DELETE"),
                    ("Access-Control-Allow-Headers", "content-type"),
                    ("Access-Control-Max-Age", "600"),
                ],
                "",
            )
        } else {
            raw_response(
                "200 OK",
                &[("Access-Control-Allow-Origin", "http://example.com")],
                "actual-ok",
            )
        }
    })
}

#[tokio::test]
async fn preflight_cache_misses_for_a_different_method() {
    let server = multi_method_caching_server();
    let client = loopback_client();
    client.set_security_context(Some(doc_context("http://example.com/page")));

    let url = format!("{}/resource", server.base());
    client
        .request("PUT", &url, b"payload")
        .await
        .expect("PUT preflights and proceeds");
    client
        .request("DELETE", &url, b"")
        .await
        .expect("DELETE proceeds on its own preflight");
    client
        .request("DELETE", &url, b"")
        .await
        .expect("repeat DELETE hits the cache");

    let recorded = server.requests();
    let options = recorded
        .iter()
        .filter(|r| r.method == "OPTIONS")
        .collect::<Vec<_>>();
    assert_eq!(
        options.len(),
        2,
        "PUT and DELETE each preflight once; the repeat DELETE hits: {recorded:?}"
    );
    assert_eq!(
        options[0].header("access-control-request-method"),
        Some("PUT")
    );
    assert_eq!(
        options[1].header("access-control-request-method"),
        Some("DELETE")
    );
    assert_eq!(
        recorded.iter().filter(|r| r.method == "DELETE").count(),
        2,
        "both DELETE actuals arrive: {recorded:?}"
    );
}

#[tokio::test]
async fn preflight_cache_misses_for_different_caller_headers() {
    let server = multi_method_caching_server();
    let client = loopback_client();
    client.set_security_context(Some(doc_context("http://example.com/page")));

    let url = format!("{}/resource", server.base());
    // `request` with a body sends a non-safelisted
    // `application/octet-stream` Content-Type, naming
    // `content-type` in the cache key's headers dimension.
    client
        .request("PUT", &url, b"payload")
        .await
        .expect("PUT with body preflights");
    // The same method and URL with an empty body sends no
    // Content-Type, so the headers dimension differs and the
    // cached grant must not cover it.
    client
        .request("PUT", &url, b"")
        .await
        .expect("bodyless PUT preflights on its own");
    // Repeating the original shape hits again.
    client
        .request("PUT", &url, b"payload")
        .await
        .expect("repeat PUT with body hits the cache");

    let recorded = server.requests();
    let options = recorded
        .iter()
        .filter(|r| r.method == "OPTIONS")
        .collect::<Vec<_>>();
    assert_eq!(
        options.len(),
        2,
        "differing caller headers miss; the identical repeat hits: {recorded:?}"
    );
    assert_eq!(
        options[0].header("access-control-request-headers"),
        Some("content-type")
    );
    assert_eq!(
        options[1].header("access-control-request-headers"),
        None,
        "the bodyless preflight names no request headers"
    );
    assert_eq!(
        recorded.iter().filter(|r| r.method == "PUT").count(),
        3,
        "all three actual PUTs arrive: {recorded:?}"
    );
}

/// A server whose preflight grants the credentialed shape
/// (explicit credentials) and whose actual responses grant
/// the origin with credentials, setting a partitioned cookie
/// on `/set-chip` so fetches become credentialed.
fn credentialed_caching_server() -> common::TestServer {
    start(|req: &RecordedRequest| {
        if req.method == "OPTIONS" {
            raw_response(
                "204 No Content",
                &[
                    ("Access-Control-Allow-Origin", "http://example.com"),
                    ("Access-Control-Allow-Methods", "PUT"),
                    ("Access-Control-Allow-Headers", "content-type"),
                    ("Access-Control-Allow-Credentials", "true"),
                    ("Access-Control-Max-Age", "600"),
                ],
                "",
            )
        } else if req.path == "/set-chip" {
            "HTTP/1.1 200 OK\r\nAccess-Control-Allow-Origin: http://example.com\r\nAccess-Control-Allow-Credentials: true\r\nSet-Cookie: chip=1; Path=/; Secure; Partitioned; SameSite=None\r\nContent-Length: 2\r\n\r\nok"
                .to_string()
        } else {
            raw_response(
                "200 OK",
                &[
                    ("Access-Control-Allow-Origin", "http://example.com"),
                    ("Access-Control-Allow-Credentials", "true"),
                ],
                "actual-ok",
            )
        }
    })
}

#[tokio::test]
async fn preflight_cache_misses_when_credentials_mode_differs() {
    // A grant cached without credentials must not cover a
    // credentialed fetch for the same URL/method/headers, and
    // vice versa: the credentials dimension is part of the key.
    let server = credentialed_caching_server();
    let client = loopback_client();
    client.set_security_context(Some(doc_context("http://example.com/page")));
    let url = format!("{}/resource", server.base());

    client
        .request("PUT", &url, b"payload")
        .await
        .expect("uncredentialed PUT preflights");
    client
        .request("PUT", &url, b"payload")
        .await
        .expect("repeat uncredentialed PUT hits the cache");

    client
        .get(&format!("{}/set-chip", server.base()))
        .await
        .expect("chip cookie stored");
    assert_eq!(client.cookie_count(), 1);

    client
        .request("PUT", &url, b"payload")
        .await
        .expect("credentialed PUT preflights on its own");
    client
        .request("PUT", &url, b"payload")
        .await
        .expect("repeat credentialed PUT hits its own cache entry");

    let recorded = server.requests();
    let options = recorded
        .iter()
        .filter(|r| r.method == "OPTIONS")
        .collect::<Vec<_>>();
    assert_eq!(
        options.len(),
        2,
        "one preflight per credentials mode, repeats hit: {recorded:?}"
    );
    // The credentialed preflight (the second wire OPTIONS) is
    // followed by an actual PUT carrying the cookie; the
    // uncredentialed one is not.
    let put_positions: Vec<usize> = recorded
        .iter()
        .enumerate()
        .filter(|(_, r)| r.method == "PUT")
        .map(|(i, _)| i)
        .collect();
    assert_eq!(put_positions.len(), 4, "{recorded:?}");
    assert_eq!(
        recorded[put_positions[0]].header("cookie"),
        None,
        "first PUT is uncredentialed"
    );
    assert_eq!(
        recorded[put_positions[2]].header("cookie"),
        Some("chip=1"),
        "third PUT carries the cookie"
    );
    assert_eq!(recorded[put_positions[3]].header("cookie"), Some("chip=1"));
}

#[tokio::test]
async fn zero_max_age_preflights_every_time() {
    let server = caching_server("0");
    let client = loopback_client();
    client.set_security_context(Some(doc_context("http://example.com/page")));

    let url = format!("{}/resource", server.base());
    for _ in 0..2 {
        client
            .request("PUT", &url, b"payload")
            .await
            .expect("authorised PUT proceeds");
    }

    let recorded = server.requests();
    assert_eq!(
        recorded.iter().filter(|r| r.method == "OPTIONS").count(),
        2,
        "max-age 0 caches nothing: {recorded:?}"
    );
}

#[tokio::test]
async fn actual_response_without_origin_grant_is_refused() {
    // M3-47 item 5: the preflight authorises, but the actual
    // response carries no Access-Control-Allow-Origin — page
    // script must not consume it, so the fetch fails.
    let server = start(|req: &RecordedRequest| {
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
    });
    let client = loopback_client();
    client.set_security_context(Some(doc_context("http://example.com/page")));

    let url = format!("{}/resource", server.base());
    let err = match client.request("PUT", &url, b"payload").await {
        Ok(_) => panic!("ungranted actual response must fail the fetch"),
        Err(e) => e,
    };
    assert!(
        err.to_string().contains("CORS actual response refused"),
        "got: {err}"
    );
    assert!(
        err.to_string().contains("Access-Control-Allow-Origin"),
        "got: {err}"
    );
    // The actual request was sent (the gate is on consuming
    // the response, not sending it).
    let recorded = server.requests();
    assert_eq!(recorded.len(), 2, "preflight then actual: {recorded:?}");
}

#[tokio::test]
async fn simple_cors_mode_response_without_grant_is_refused() {
    // A simple CORS-mode GET skips the preflight but its
    // response is still CORS-checked (M3-47 item 5).
    let server = start(|_req: &RecordedRequest| raw_response("200 OK", &[], "data"));
    let client = loopback_client();
    client.set_security_context(Some(doc_context("http://example.com/page")));

    let url = format!("{}/data", server.base());
    let err = match client.get(&url).await {
        Ok(_) => panic!("ungranted simple response must fail the fetch"),
        Err(e) => e,
    };
    assert!(
        err.to_string().contains("CORS actual response refused"),
        "got: {err}"
    );
}

#[tokio::test]
async fn actual_origin_header_rules_by_context_and_method() {
    // M3-47 item 2: CORS-mode requests and POSTs carry Origin
    // under a document context; navigations and no-context
    // fetches never do.
    let server = start(|_req: &RecordedRequest| {
        raw_response("200 OK", &[("Access-Control-Allow-Origin", "*")], "ok")
    });

    // No context: no Origin on GET or POST.
    let bare = loopback_client();
    bare.get(&format!("{}/a", server.base()))
        .await
        .expect("no-context GET");
    bare.request("POST", &format!("{}/b", server.base()), b"")
        .await
        .expect("no-context POST");

    // Document context (CORS-mode Connect): Origin on both.
    let documented = loopback_client();
    documented.set_security_context(Some(doc_context("http://example.com/page")));
    documented
        .get(&format!("{}/c", server.base()))
        .await
        .expect("documented GET");
    documented
        .request("POST", &format!("{}/d", server.base()), b"")
        .await
        .expect("documented POST");

    // Navigation context: no Origin even for a POST.
    let navigating = loopback_client();
    let mut nav = doc_context("http://example.com/page");
    nav.is_navigation = true;
    navigating.set_security_context(Some(nav));
    navigating
        .request("POST", &format!("{}/e", server.base()), b"")
        .await
        .expect("navigation POST");

    let recorded = server.requests();
    let by_path: std::collections::HashMap<&str, Option<&str>> = recorded
        .iter()
        .map(|r| (r.path.as_str(), r.header("origin")))
        .collect();
    assert_eq!(by_path["/a"], None, "no-context GET carries no Origin");
    assert_eq!(by_path["/b"], None, "no-context POST carries no Origin");
    assert_eq!(
        by_path["/c"],
        Some("http://example.com"),
        "CORS-mode GET carries Origin"
    );
    assert_eq!(
        by_path["/d"],
        Some("http://example.com"),
        "CORS-mode POST carries Origin"
    );
    assert_eq!(by_path["/e"], None, "navigation POST carries no Origin");
}

#[tokio::test]
async fn preflight_after_cross_origin_redirect_sends_null_origin() {
    // M3-47 item 6: a 307 cross-origin redirect replays the
    // non-simple PUT at the second origin, whose preflight
    // carries `Origin: null` (the request's origin went opaque
    // at the redirect) and whose grants must echo `null`.
    let target = start(|req: &RecordedRequest| {
        if req.method == "OPTIONS" {
            raw_response(
                "204 No Content",
                &[
                    ("Access-Control-Allow-Origin", "null"),
                    ("Access-Control-Allow-Methods", "PUT"),
                    ("Access-Control-Allow-Headers", "content-type"),
                ],
                "",
            )
        } else {
            raw_response(
                "200 OK",
                &[("Access-Control-Allow-Origin", "null")],
                "final-ok",
            )
        }
    });
    let target_base = target.base();
    let origin_server = start(move |req: &RecordedRequest| {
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
            raw_response(
                "307 Temporary Redirect",
                &[
                    ("Access-Control-Allow-Origin", "http://example.com"),
                    ("Location", &format!("{target_base}/final")),
                ],
                "",
            )
        }
    });
    let client = loopback_client();
    client.set_security_context(Some(doc_context("http://example.com/page")));

    let url = format!("{}/start", origin_server.base());
    let response = client
        .request("PUT", &url, b"payload")
        .await
        .expect("redirected PUT is re-preflighted as null and proceeds");
    assert_eq!(response.status, 200);
    assert_eq!(response.body, b"final-ok");

    let target_requests = target.requests();
    assert_eq!(target_requests.len(), 2, "{target_requests:?}");
    assert_eq!(target_requests[0].method, "OPTIONS");
    assert_eq!(
        target_requests[0].header("origin"),
        Some("null"),
        "post-redirect preflight sends Origin: null"
    );
    assert_eq!(target_requests[1].method, "PUT");
    assert_eq!(
        target_requests[1].header("origin"),
        Some("null"),
        "post-redirect actual request sends Origin: null"
    );
    assert_eq!(target_requests[1].body, b"payload");
}

// --- Review round on PR #194: referrer-policy Origin, redirect
// taint, and CORS checks on redirect responses ---

#[tokio::test]
async fn non_cors_form_post_origin_follows_referrer_policy() {
    // Fetch §3.2: a non-CORS POST (a form submission) identifies
    // the page only as far as its referrer policy allows —
    // `no-referrer` sends `Origin: null`, and `same-origin`
    // sends `null` cross-origin, even though a CORS-mode
    // request from the same page would send the real origin.
    let server = start(|_req: &RecordedRequest| raw_response("200 OK", &[], "posted"));

    for (policy, path) in [
        ("no-referrer", "/no-referrer"),
        ("same-origin", "/same-origin"),
    ] {
        let client = loopback_client();
        let mut context = doc_context("http://example.com/page");
        context.fetch_kind = CspFetchKind::Form;
        context.document_headers.referrer_policy = Some(policy.to_string());
        client.set_security_context(Some(context));

        client
            .post(&format!("{}{path}", server.base()), b"a=1")
            .await
            .expect("form POST proceeds");
    }

    let recorded = server.requests();
    assert_eq!(recorded.len(), 2, "{recorded:?}");
    for request in &recorded {
        assert_eq!(
            request.header("origin"),
            Some("null"),
            "form POST under a suppressing referrer policy sends Origin: null: {request:?}"
        );
        assert_eq!(
            request.header("referer"),
            None,
            "no Referer either: {request:?}"
        );
    }
}

#[tokio::test]
async fn first_redirect_from_document_origin_keeps_real_origin() {
    // Fetch redirect-taint: a first redirect from the
    // document's own origin (A) to another origin (B) does not
    // taint — B still sees `Origin: A` and may grant A. Only a
    // redirect *from* an already cross-origin URL taints (the
    // `null` case pinned above).
    let target = start(|req: &RecordedRequest| {
        let origin = req.header("origin").unwrap_or("null").to_string();
        raw_response(
            "200 OK",
            &[("Access-Control-Allow-Origin", &origin)],
            "final-ok",
        )
    });
    let target_base = target.base();
    let first = start(move |_req: &RecordedRequest| {
        raw_response(
            "302 Found",
            &[("Location", &format!("{target_base}/final"))],
            "",
        )
    });
    let client = loopback_client();
    client.set_security_context(Some(doc_context(&format!("{}/page", first.base()))));

    let response = client
        .get(&format!("{}/start", first.base()))
        .await
        .expect("A -> B redirect proceeds with the real origin");
    assert_eq!(response.status, 200);
    assert_eq!(response.body, b"final-ok");

    let target_requests = target.requests();
    assert_eq!(target_requests.len(), 1, "{target_requests:?}");
    assert_eq!(
        target_requests[0].header("origin"),
        Some(first.base().as_str()),
        "first cross-origin hop sends Origin: A, not null"
    );
}

#[tokio::test]
async fn put_redirect_from_document_origin_preflights_with_real_origin() {
    // The 307 PUT shape of the same rule: the replayed PUT at B
    // is preflighted with `Origin: A` (not `null`), and B grants
    // A on both the preflight and the actual response.
    let target = start(|req: &RecordedRequest| {
        let origin = req.header("origin").unwrap_or("null").to_string();
        if req.method == "OPTIONS" {
            raw_response(
                "204 No Content",
                &[
                    ("Access-Control-Allow-Origin", &origin),
                    ("Access-Control-Allow-Methods", "PUT"),
                    ("Access-Control-Allow-Headers", "content-type"),
                ],
                "",
            )
        } else {
            raw_response(
                "200 OK",
                &[("Access-Control-Allow-Origin", &origin)],
                "final-ok",
            )
        }
    });
    let target_base = target.base();
    let first = start(move |_req: &RecordedRequest| {
        raw_response(
            "307 Temporary Redirect",
            &[("Location", &format!("{target_base}/final"))],
            "",
        )
    });
    let client = loopback_client();
    client.set_security_context(Some(doc_context(&format!("{}/page", first.base()))));

    let response = client
        .request("PUT", &format!("{}/start", first.base()), b"payload")
        .await
        .expect("redirected PUT is preflighted at B as origin A and proceeds");
    assert_eq!(response.status, 200);
    assert_eq!(response.body, b"final-ok");

    let target_requests = target.requests();
    assert_eq!(target_requests.len(), 2, "{target_requests:?}");
    assert_eq!(target_requests[0].method, "OPTIONS");
    assert_eq!(
        target_requests[0].header("origin"),
        Some(first.base().as_str()),
        "preflight at B sends Origin: A, not null"
    );
    assert_eq!(target_requests[1].method, "PUT");
    assert_eq!(
        target_requests[1].header("origin"),
        Some(first.base().as_str()),
        "actual PUT at B sends Origin: A, not null"
    );
    assert_eq!(target_requests[1].body, b"payload");
}

#[tokio::test]
async fn redirect_response_without_cors_grant_is_refused_before_following() {
    // Fetch "HTTP fetch" runs the CORS check on a response
    // before redirect handling: a preflighted PUT whose actual
    // response is a 307 carrying no grant (and a cookie) must
    // fail here — the redirect is not followed, the body is
    // not replayed at the next origin, and the refused
    // response's cookie is not stored.
    let target = start(|_req: &RecordedRequest| {
        raw_response(
            "200 OK",
            &[("Access-Control-Allow-Origin", "null")],
            "final-ok",
        )
    });
    let target_base = target.base();
    let origin_server = start(move |req: &RecordedRequest| {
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
            raw_response(
                "307 Temporary Redirect",
                &[
                    ("Location", &format!("{target_base}/final")),
                    ("Set-Cookie", "hop=1; Path=/"),
                ],
                "",
            )
        }
    });
    let client = loopback_client();
    client.set_security_context(Some(doc_context("http://example.com/page")));

    let err = match client
        .request(
            "PUT",
            &format!("{}/start", origin_server.base()),
            b"payload",
        )
        .await
    {
        Ok(_) => panic!("ungranted redirect response must fail the fetch"),
        Err(e) => e,
    };
    assert!(
        err.to_string().contains("CORS actual response refused"),
        "got: {err}"
    );

    let recorded = origin_server.requests();
    assert_eq!(
        recorded
            .iter()
            .map(|r| r.method.as_str())
            .collect::<Vec<_>>(),
        vec!["OPTIONS", "PUT"],
        "preflight then actual, nothing after: {recorded:?}"
    );
    assert_eq!(
        target.requests().len(),
        0,
        "the redirect must not be followed: {:?}",
        target.requests()
    );
    assert_eq!(
        client.cookie_count(),
        0,
        "a refused redirect response's cookies are not stored"
    );
}

// --- Review round on PR #194: the streaming engine's CORS path ---
//
// `get_streaming` / `get_streaming_for_kind` run the same
// per-hop CORS gate as the buffered `get`/`request` paths
// (`cors_hop_context`, preflight, actual-response check,
// redirect taint), but the buffered fixtures above cannot
// prove the streaming loop wires them in: its preflight call,
// its `Origin` extra header and its check-ahead-of-delivery
// are separate code (M3-47 review round). These three cases
// drive the streaming entry points directly, under a
// `Connect` document context, for each streaming-only surface.

#[tokio::test]
async fn cors_streaming_sends_actual_origin_and_delivers_granted_body() {
    // Actual-request `Origin` emission on the streaming
    // request itself: the recorded hop carries the document
    // origin, and the granted body streams through to the
    // caller. Exercised through both the installed `Connect`
    // context (`get_streaming`) and an explicit kind override
    // (`get_streaming_for_kind`), which must agree.
    let server = start(|_req: &RecordedRequest| {
        raw_response(
            "200 OK",
            &[("Access-Control-Allow-Origin", "http://example.com")],
            "streamed-ok",
        )
    });

    let via_context = loopback_client();
    via_context.set_security_context(Some(doc_context("http://example.com/page")));
    let response = via_context
        .get_streaming(&format!("{}/via-context", server.base()))
        .await
        .expect("granted streaming GET proceeds");
    assert_eq!(response.status(), 200);
    assert_eq!(
        response
            .headers()
            .get("access-control-allow-origin")
            .map(String::as_str),
        Some("http://example.com")
    );
    let collected = response.collect().await.expect("streamed body collects");
    assert_eq!(collected.body, b"streamed-ok");

    // The installed context declares `ScriptElem`; the override
    // makes this entry a CORS-mode `Connect` fetch by kind.
    let via_kind = loopback_client();
    let mut script_context = doc_context("http://example.com/page");
    script_context.fetch_kind = CspFetchKind::ScriptElem;
    via_kind.set_security_context(Some(script_context));
    let response = via_kind
        .get_streaming_for_kind(
            &format!("{}/via-kind", server.base()),
            CspFetchKind::Connect,
        )
        .await
        .expect("kind-overridden streaming GET proceeds");
    assert_eq!(response.status(), 200);
    let collected = response.collect().await.expect("streamed body collects");
    assert_eq!(collected.body, b"streamed-ok");

    let recorded = server.requests();
    assert_eq!(recorded.len(), 2, "{recorded:?}");
    for request in &recorded {
        assert_eq!(
            request.header("origin"),
            Some("http://example.com"),
            "streaming actual request carries Origin: {request:?}"
        );
        assert_eq!(request.method, "GET");
    }
}

#[tokio::test]
async fn cors_streaming_refuses_ungranted_response_before_delivery() {
    // Actual-response refusal on the streaming path: a
    // CORS-mode streaming GET whose response carries no
    // `Access-Control-Allow-Origin` fails the call itself —
    // no `StreamingResponse` is handed to the caller, so the
    // ungranted body can never be read. The request did go
    // out (the gate is on consuming the response).
    let server = start(|_req: &RecordedRequest| raw_response("200 OK", &[], "secret-body"));
    let client = loopback_client();
    client.set_security_context(Some(doc_context("http://example.com/page")));

    let err = match client
        .get_streaming(&format!("{}/data", server.base()))
        .await
    {
        Ok(_) => panic!("ungranted streaming response must fail before delivery"),
        Err(e) => e,
    };
    assert!(
        err.to_string().contains("CORS actual response refused"),
        "got: {err}"
    );
    assert!(
        err.to_string().contains("Access-Control-Allow-Origin"),
        "got: {err}"
    );

    let recorded = server.requests();
    assert_eq!(
        recorded.len(),
        1,
        "the actual GET was sent, its response refused: {recorded:?}"
    );
    assert_eq!(recorded[0].method, "GET");
    assert_eq!(
        recorded[0].header("origin"),
        Some("http://example.com"),
        "the refused streaming request still carried Origin"
    );
}

#[tokio::test]
async fn cors_streaming_redirect_taints_origin_to_null_after_cross_origin_hop() {
    // Cross-origin redirect taint on the streaming path: the
    // chain starts cross-origin with the document, so the
    // first hop's redirect from an already cross-origin URL
    // taints the request origin — the hop at the second
    // origin carries `Origin: null` and must be granted
    // exactly that. (The first redirect is itself checked
    // at its hop and grants the document origin.)
    let target = start(|_req: &RecordedRequest| {
        raw_response(
            "200 OK",
            &[("Access-Control-Allow-Origin", "null")],
            "final-ok",
        )
    });
    let target_base = target.base();
    let origin_server = start(move |_req: &RecordedRequest| {
        raw_response(
            "302 Found",
            &[
                ("Access-Control-Allow-Origin", "http://example.com"),
                ("Location", &format!("{target_base}/final")),
            ],
            "",
        )
    });
    let client = loopback_client();
    client.set_security_context(Some(doc_context("http://example.com/page")));

    let response = client
        .get_streaming(&format!("{}/start", origin_server.base()))
        .await
        .expect("tainted streaming redirect proceeds to the null grant");
    assert_eq!(response.status(), 200);
    let collected = response.collect().await.expect("streamed body collects");
    assert_eq!(collected.body, b"final-ok");

    let first_requests = origin_server.requests();
    assert_eq!(first_requests.len(), 1, "{first_requests:?}");
    assert_eq!(
        first_requests[0].header("origin"),
        Some("http://example.com"),
        "the chain starts with the real origin"
    );

    let target_requests = target.requests();
    assert_eq!(target_requests.len(), 1, "{target_requests:?}");
    assert_eq!(
        target_requests[0].header("origin"),
        Some("null"),
        "after a cross-origin hop from a cross-origin URL the streaming \
         request sends Origin: null"
    );
}

#[tokio::test]
async fn caller_header_fetch_preflights_and_sends_the_header() {
    // M3-90: `request_with_headers` (the page fetch model) names
    // a non-safelisted caller header in the preflight, requires
    // its coverage, and sends it on the actual request beside
    // the document `Origin`; the hop `Content-Type` comes from
    // the caller header, not the `request` default.
    let server = start(|req: &RecordedRequest| {
        if req.method == "OPTIONS" {
            raw_response(
                "204 No Content",
                &[
                    ("Access-Control-Allow-Origin", "http://example.com"),
                    ("Access-Control-Allow-Methods", "GET"),
                    ("Access-Control-Allow-Headers", "x-custom, content-type"),
                ],
                "",
            )
        } else {
            raw_response(
                "200 OK",
                &[("Access-Control-Allow-Origin", "http://example.com")],
                "hdr-ok",
            )
        }
    });
    let client = loopback_client();
    client.set_security_context(Some(doc_context("http://example.com/page")));

    let url = format!("{}/hdr", server.base());
    let response = client
        .request_with_headers(
            "GET",
            &url,
            &[
                ("X-Custom".to_string(), "yes".to_string()),
                ("Content-Type".to_string(), "application/json".to_string()),
            ],
            b"{}",
        )
        .await
        .expect("caller-header fetch proceeds after its preflight");
    assert_eq!(response.status, 200);
    assert_eq!(response.body, b"hdr-ok");
    assert_eq!(
        response.final_url, url,
        "final URL after the (unredirected) chain"
    );

    let recorded = server.requests();
    assert_eq!(recorded.len(), 2, "preflight then actual: {recorded:?}");
    assert_eq!(recorded[0].method, "OPTIONS");
    assert_eq!(
        recorded[0].header("access-control-request-headers"),
        Some("content-type, x-custom"),
        "both non-safelisted caller headers are named, sorted"
    );
    assert_eq!(recorded[1].method, "GET");
    assert_eq!(
        recorded[1].header("x-custom"),
        Some("yes"),
        "actual request carries the caller header (name lowercased)"
    );
    assert_eq!(
        recorded[1].header("content-type"),
        Some("application/json"),
        "caller content type wins over the octet-stream default"
    );
    assert_eq!(
        recorded[1].header("origin"),
        Some("http://example.com"),
        "actual request still carries the document Origin"
    );
    assert_eq!(recorded[1].body, b"{}");
}

#[tokio::test]
async fn preflight_cache_key_distinguishes_comma_containing_values() {
    // Fix round (PR #207): the cache key must not serialise
    // header pairs into one comma-joined string. The server
    // grants only header `a` (with a long max-age) whatever the
    // preflight names, so a grant cached for `{a: '1,b:2'}`
    // must never cover the different header set
    // `{a: '1', b: '2'}` — under the old joined-string key both
    // serialised to `a:1,b:2` and the second fetch skipped its
    // preflight, sending the never-granted header `b`.
    let server = start(|req: &RecordedRequest| {
        if req.method == "OPTIONS" {
            raw_response(
                "204 No Content",
                &[
                    ("Access-Control-Allow-Origin", "http://example.com"),
                    ("Access-Control-Allow-Methods", "GET"),
                    ("Access-Control-Allow-Headers", "a"),
                    ("Access-Control-Max-Age", "600"),
                ],
                "",
            )
        } else {
            raw_response(
                "200 OK",
                &[("Access-Control-Allow-Origin", "http://example.com")],
                "actual-ok",
            )
        }
    });
    let client = loopback_client();
    client.set_security_context(Some(doc_context("http://example.com/page")));
    let url = format!("{}/resource", server.base());

    let response = client
        .request_with_headers("GET", &url, &[("a".to_string(), "1,b:2".to_string())], b"")
        .await
        .expect("first fetch preflights, is granted `a`, and proceeds");
    assert_eq!(response.body, b"actual-ok");

    // The colliding header set: its own preflight must go on
    // the wire (naming `a` and `b`) and be refused, because
    // the server granted only `a` — no actual request is sent.
    let err = match client
        .request_with_headers(
            "GET",
            &url,
            &[
                ("a".to_string(), "1".to_string()),
                ("b".to_string(), "2".to_string()),
            ],
            b"",
        )
        .await
    {
        Ok(_) => panic!("second fetch must not reuse the first fetch's cached grant"),
        Err(e) => e,
    };
    assert!(
        err.to_string().contains("CORS preflight refused"),
        "refusal is the preflight verdict, not a transport error: {err}"
    );

    // Repeating the first shape still hits its own cache entry.
    let response = client
        .request_with_headers("GET", &url, &[("a".to_string(), "1,b:2".to_string())], b"")
        .await
        .expect("repeat of the granted shape hits the cache");
    assert_eq!(response.body, b"actual-ok");

    let recorded = server.requests();
    let options = recorded
        .iter()
        .filter(|r| r.method == "OPTIONS")
        .collect::<Vec<_>>();
    assert_eq!(
        options.len(),
        2,
        "one preflight per distinct header set; the repeat hits: {recorded:?}"
    );
    assert_eq!(
        options[1].header("access-control-request-headers"),
        Some("a, b")
    );
    assert_eq!(
        recorded.iter().filter(|r| r.method == "GET").count(),
        2,
        "only the two granted fetches send actual requests: {recorded:?}"
    );
}
