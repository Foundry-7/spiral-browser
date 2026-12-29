//! Integration tests for M3-62 (ADR 0052): `Content-Encoding`
//! negotiation and transparent decode (gzip/deflate/brotli/
//! zstd, buffered and streaming, under a decompressed-size
//! limit) plus the RFC 9111 memory cache (freshness, ETag /
//! Last-Modified revalidation, `no-store`, `Vary`, and
//! `StorageKey` partitioning). Everything runs against the
//! loopback harness in `tests/common`; no external network.

mod common;

use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use common::{loopback_client, start, start_bytes, TestServer};
use spiral_core::Url;
use spiral_network::policy::{CspFetchKind, ResponseSecurityHeaders};
use spiral_network::{HttpCache, Origin, SecurityContext};

const PLAIN: &[u8] = b"hello compressed world, hello compressed world, hello!";

fn gz(data: &[u8]) -> Vec<u8> {
    let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    enc.write_all(data).expect("gzip write");
    enc.finish().expect("gzip finish")
}

fn zlib(data: &[u8]) -> Vec<u8> {
    let mut enc = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
    enc.write_all(data).expect("zlib write");
    enc.finish().expect("zlib finish")
}

fn br(data: &[u8]) -> Vec<u8> {
    let mut enc = brotli::CompressorWriter::new(Vec::new(), 4096, 5, 22);
    enc.write_all(data).expect("brotli write");
    enc.flush().expect("brotli flush");
    enc.into_inner()
}

fn zstd(data: &[u8]) -> Vec<u8> {
    let mut enc = zstd::stream::write::Encoder::new(Vec::new(), 3).expect("zstd encoder");
    enc.write_all(data).expect("zstd write");
    enc.finish().expect("zstd finish")
}

/// A raw HTTP/1.1 response with a correct `Content-Length`.
fn raw(status: &str, headers: &[(&str, &str)], body: &[u8]) -> Vec<u8> {
    let mut out = format!("HTTP/1.1 {status}\r\n").into_bytes();
    for (name, value) in headers {
        out.extend_from_slice(format!("{name}: {value}\r\n").as_bytes());
    }
    out.extend_from_slice(format!("Content-Length: {}\r\n\r\n", body.len()).as_bytes());
    out.extend_from_slice(body);
    out
}

fn path_count(server: &TestServer, path: &str) -> usize {
    server.paths().iter().filter(|p| *p == path).count()
}

/// A non-navigation document context for the review-round
/// tests below (referer sender, CORS gate): `unsafe-url`
/// sends the full document URL as `Referer`, so two pages of
/// one site send distinct referers for the same target.
fn doc_context(document: &str, kind: CspFetchKind) -> SecurityContext {
    let mut context = SecurityContext {
        document_url: Url::parse(document).expect("document url"),
        document_headers: ResponseSecurityHeaders::default(),
        is_navigation: false,
        fetch_kind: kind,
        navigation_initiator: None,
    };
    context.document_headers.referrer_policy = Some("unsafe-url".to_string());
    context
}

async fn accept_language_request(
    client: &spiral_network::Client<common::FixedResolver>,
    url: &str,
    language: &str,
) -> spiral_core::Result<spiral_network::HttpResponse> {
    client
        .request_with_headers(
            "GET",
            url,
            &[("accept-language".to_string(), language.to_string())],
            &[],
        )
        .await
}

#[tokio::test]
async fn gzip_is_advertised_requested_and_decoded_buffered() {
    let wire = gz(PLAIN);
    let server = start_bytes(move |_| {
        raw(
            "200 OK",
            &[("Content-Type", "text/plain"), ("Content-Encoding", "gzip")],
            &wire,
        )
    });
    let url = format!("{}/page", server.base());
    let response = loopback_client()
        .get(&url)
        .await
        .expect("gzip GET succeeds");
    assert_eq!(response.status, 200);
    assert_eq!(response.body, PLAIN);
    assert!(
        !response.headers.contains_key("content-encoding"),
        "decoded response must not claim the wire encoding: {:?}",
        response.headers
    );
    assert!(
        !response.headers.contains_key("content-length"),
        "the wire Content-Length must not survive decoding surface"
    );
    let recorded = server.requests();
    assert_eq!(recorded.len(), 1);
    let advertised = recorded[0]
        .header("accept-encoding")
        .expect("client advertises Accept-Encoding");
    for token in ["gzip", "br", "zstd"] {
        assert!(
            advertised.contains(token),
            "{token} missing from {advertised:?}"
        );
    }
}

#[tokio::test]
async fn deflate_brotli_and_zstd_decode_buffered() {
    let server = start_bytes(|request| {
        let (encoding, body): (&str, Vec<u8>) = match request.path.as_str() {
            "/deflate" => ("deflate", zlib(PLAIN)),
            "/br" => ("br", br(PLAIN)),
            "/zstd" => ("zstd", zstd(PLAIN)),
            _ => ("identity", PLAIN.to_vec()),
        };
        raw(
            "200 OK",
            &[
                ("Content-Type", "text/plain"),
                ("Content-Encoding", encoding),
            ],
            &body,
        )
    });
    let client = loopback_client();
    for path in ["/deflate", "/br", "/zstd", "/plain"] {
        let url = format!("{}{path}", server.base());
        let response = client.get(&url).await.expect("GET succeeds");
        assert_eq!(response.body, PLAIN, "{path} must decode to the plain body");
    }
}

#[tokio::test]
async fn streaming_decodes_brotli_chunk_by_chunk() {
    let wire = br(PLAIN);
    let server = start_bytes(move |_| raw("200 OK", &[("Content-Encoding", "br")], &wire));
    let url = format!("{}/stream", server.base());
    let mut response = loopback_client()
        .get_streaming(&url)
        .await
        .expect("stream opens");
    assert_eq!(response.status(), 200);
    assert!(!response.headers().contains_key("content-encoding"));
    let mut body = Vec::new();
    while let Some(chunk) = response.next_chunk().await.expect("chunk reads") {
        body.extend_from_slice(&chunk);
    }
    assert_eq!(body, PLAIN);
}

#[tokio::test]
async fn streaming_decodes_gzip_collect() {
    let server = start_bytes(|_| raw("200 OK", &[("Content-Encoding", "gzip")], &gz(PLAIN)));
    let url = format!("{}/page", server.base());
    let response = loopback_client()
        .get_streaming(&url)
        .await
        .expect("stream opens")
        .collect()
        .await
        .expect("collect decodes");
    assert_eq!(response.body, PLAIN);
}

#[tokio::test]
async fn unknown_content_encoding_is_an_error_not_a_pass_through() {
    let server = start_bytes(|_| raw("200 OK", &[("Content-Encoding", "compress")], b"whatever"));
    let url = format!("{}/page", server.base());
    let err = loopback_client()
        .get(&url)
        .await
        .map(|_| ())
        .expect_err("unknown encoding must fail buffered");
    assert!(
        err.to_string().contains("unsupported Content-Encoding"),
        "got: {err}"
    );
    let err = loopback_client()
        .get_streaming(&url)
        .await
        .map(|_| ())
        .expect_err("unknown encoding must fail streaming at header time");
    assert!(
        err.to_string().contains("unsupported Content-Encoding"),
        "got: {err}"
    );
}

#[tokio::test]
async fn decompressed_size_limit_fails_buffered_and_streaming() {
    let server = start_bytes(|_| raw("200 OK", &[("Content-Encoding", "gzip")], &gz(PLAIN)));
    let url = format!("{}/page", server.base());
    let mut client = loopback_client();
    client.set_max_decompressed_bytes(8);
    let err = client
        .get(&url)
        .await
        .map(|_| ())
        .expect_err("buffered over limit must fail");
    assert!(err.to_string().contains("exceeds"), "got: {err}");
    let err = client
        .get_streaming(&url)
        .await
        .expect("stream opens")
        .collect()
        .await
        .map(|_| ())
        .expect_err("streamed over limit must fail");
    assert!(err.to_string().contains("exceeds"), "got: {err}");
}

#[tokio::test]
async fn identity_responses_still_carry_the_advertisement() {
    let server = start(|_| common::ok("plain"));
    let url = format!("{}/", server.base());
    let response = loopback_client().get(&url).await.expect("plain GET");
    assert_eq!(response.body, b"plain");
    let recorded = server.requests();
    assert!(
        recorded[0].header("accept-encoding").is_some(),
        "Accept-Encoding rides identity requests too"
    );
}

#[tokio::test]
async fn fresh_cache_entry_serves_without_a_second_fetch() {
    let server = start_bytes(|_| {
        raw(
            "200 OK",
            &[
                ("Cache-Control", "max-age=60"),
                ("Content-Type", "text/plain"),
            ],
            b"cached-body",
        )
    });
    let url = format!("{}/page", server.base());
    let client = loopback_client();
    let first = client.get(&url).await.expect("first fetch");
    let second = client.get(&url).await.expect("second fetch (cache)");
    assert_eq!(first.body, b"cached-body");
    assert_eq!(second.body, b"cached-body");
    assert_eq!(
        path_count(&server, "/page"),
        1,
        "second serve must not dial"
    );
    assert!(
        second.headers.contains_key("age"),
        "cache serve carries a refreshed Age: {:?}",
        second.headers
    );
}

#[tokio::test]
async fn no_store_responses_are_refetched_every_time() {
    let server = start_bytes(|_| {
        raw(
            "200 OK",
            &[("Cache-Control", "no-store, max-age=60")],
            b"ephemeral",
        )
    });
    let url = format!("{}/page", server.base());
    let client = loopback_client();
    client.get(&url).await.expect("first");
    client.get(&url).await.expect("second");
    assert_eq!(path_count(&server, "/page"), 2);
}

#[tokio::test]
async fn etag_revalidation_304_refreshes_the_entry() {
    let server = start_bytes(|request| {
        if request.header("if-none-match") == Some("\"v1\"") {
            raw(
                "304 Not Modified",
                &[("Cache-Control", "max-age=60"), ("ETag", "\"v1\"")],
                &[],
            )
        } else {
            raw(
                "200 OK",
                &[("Cache-Control", "max-age=0"), ("ETag", "\"v1\"")],
                b"version-one",
            )
        }
    });
    let url = format!("{}/page", server.base());
    let client = loopback_client();
    let first = client.get(&url).await.expect("first fetch");
    assert_eq!(first.body, b"version-one");
    let second = client.get(&url).await.expect("revalidated serve");
    assert_eq!(second.body, b"version-one");
    assert_eq!(path_count(&server, "/page"), 2);
    let recorded = server.requests();
    assert_eq!(recorded[1].header("if-none-match"), Some("\"v1\""));
    // The 304 renewed freshness: a third GET needs no network.
    let third = client.get(&url).await.expect("third fetch (fresh again)");
    assert_eq!(third.body, b"version-one");
    assert_eq!(path_count(&server, "/page"), 2);
}

#[tokio::test]
async fn last_modified_revalidation_uses_if_modified_since() {
    let server = start_bytes(|request| {
        if request.header("if-modified-since") == Some("Tue, 14 Nov 2023 22:13:20 GMT") {
            raw("304 Not Modified", &[("Cache-Control", "max-age=60")], &[])
        } else {
            raw(
                "200 OK",
                &[
                    ("Cache-Control", "max-age=0"),
                    ("Last-Modified", "Tue, 14 Nov 2023 22:13:20 GMT"),
                ],
                b"lm-body",
            )
        }
    });
    let url = format!("{}/page", server.base());
    let client = loopback_client();
    assert_eq!(client.get(&url).await.expect("first").body, b"lm-body");
    assert_eq!(
        client.get(&url).await.expect("revalidated").body,
        b"lm-body"
    );
    let recorded = server.requests();
    assert_eq!(
        recorded[1].header("if-modified-since"),
        Some("Tue, 14 Nov 2023 22:13:20 GMT")
    );
}

#[tokio::test]
async fn revalidation_200_replaces_the_stale_entry() {
    let server = start_bytes(|request| {
        if request.header("if-none-match").is_some() {
            raw(
                "200 OK",
                &[("Cache-Control", "max-age=60"), ("ETag", "\"v2\"")],
                b"version-two",
            )
        } else {
            raw(
                "200 OK",
                &[("Cache-Control", "max-age=0"), ("ETag", "\"v1\"")],
                b"version-one",
            )
        }
    });
    let url = format!("{}/page", server.base());
    let client = loopback_client();
    assert_eq!(client.get(&url).await.expect("first").body, b"version-one");
    assert_eq!(
        client.get(&url).await.expect("replaced").body,
        b"version-two"
    );
    assert_eq!(
        client.get(&url).await.expect("fresh v2").body,
        b"version-two"
    );
    assert_eq!(path_count(&server, "/page"), 2);
}

#[tokio::test]
async fn vary_partitions_variants_by_request_header() {
    let server = start_bytes(|request| {
        let language = request.header("accept-language").unwrap_or("none");
        let body = format!("lang:{language}");
        raw(
            "200 OK",
            &[("Cache-Control", "max-age=60"), ("Vary", "Accept-Language")],
            body.as_bytes(),
        )
    });
    let url = format!("{}/page", server.base());
    let client = loopback_client();
    let en = accept_language_request(&client, &url, "en")
        .await
        .expect("en");
    let fr = accept_language_request(&client, &url, "fr")
        .await
        .expect("fr");
    let en_again = accept_language_request(&client, &url, "en")
        .await
        .expect("en again (cache)");
    assert_eq!(en.body, b"lang:en");
    assert_eq!(fr.body, b"lang:fr");
    assert_eq!(en_again.body, b"lang:en");
    assert_eq!(
        path_count(&server, "/page"),
        2,
        "third serve is the en cache hit"
    );
}

#[tokio::test]
async fn cache_is_partitioned_by_storage_key() {
    let server = start_bytes(|_| raw("200 OK", &[("Cache-Control", "max-age=60")], b"partitioned"));
    let url = format!("{}/page", server.base());
    let mut client = loopback_client();
    let first = client.get(&url).await.expect("first-party fetch");
    assert_eq!(first.body, b"partitioned");
    assert_eq!(path_count(&server, "/page"), 1);
    // Embedding under another top-level site partitions the
    // same URL away: the first-party entry stays invisible.
    client.set_top_level_site(Some(
        Origin::parse("http://example.com/").expect("top site parses"),
    ));
    let partitioned = client.get(&url).await.expect("partitioned fetch");
    assert_eq!(partitioned.body, b"partitioned");
    assert_eq!(path_count(&server, "/page"), 2);
    // Back to first-party: the original entry serves again.
    client.set_top_level_site(None);
    let again = client.get(&url).await.expect("first-party cache hit");
    assert_eq!(again.body, b"partitioned");
    assert_eq!(path_count(&server, "/page"), 2);
}

#[tokio::test]
async fn authorized_responses_without_public_are_not_stored() {
    let server = start_bytes(|_| raw("200 OK", &[("Cache-Control", "max-age=60")], b"secret-ish"));
    let url = format!("{}/page", server.base());
    let client = loopback_client();
    let headers = vec![("authorization".to_string(), "Bearer token".to_string())];
    client
        .request_with_headers("GET", &url, &headers, &[])
        .await
        .expect("first authorized fetch");
    client
        .request_with_headers("GET", &url, &headers, &[])
        .await
        .expect("second authorized fetch");
    assert_eq!(path_count(&server, "/page"), 2);
}

#[tokio::test]
async fn only_if_cached_misses_with_504_and_no_network() {
    let server = start_bytes(|_| raw("200 OK", &[("Cache-Control", "max-age=60")], b"body"));
    let url = format!("{}/page", server.base());
    let client = loopback_client();
    let response = client
        .request_with_headers(
            "GET",
            &url,
            &[("cache-control".to_string(), "only-if-cached".to_string())],
            &[],
        )
        .await
        .expect("504 is an answer, not an error");
    assert_eq!(response.status, 504);
    assert_eq!(path_count(&server, "/page"), 0);
}

#[tokio::test]
async fn streaming_fetches_populate_and_serve_the_cache_decoded() {
    let wire = gz(PLAIN);
    let server = start_bytes(move |_| {
        raw(
            "200 OK",
            &[
                ("Cache-Control", "max-age=60"),
                ("Content-Encoding", "gzip"),
            ],
            &wire,
        )
    });
    let url = format!("{}/page", server.base());
    let client = loopback_client();
    let first = client
        .get_streaming(&url)
        .await
        .expect("stream opens")
        .collect()
        .await
        .expect("first collect");
    assert_eq!(first.body, PLAIN);
    let second = client
        .get_streaming(&url)
        .await
        .expect("cache stream opens")
        .collect()
        .await
        .expect("second collect");
    assert_eq!(second.body, PLAIN);
    assert_eq!(
        path_count(&server, "/page"),
        1,
        "second stream must be the cache"
    );
}

#[tokio::test]
async fn redirect_targets_cache_but_hops_do_not() {
    let server = start_bytes(|request| match request.path.as_str() {
        "/old" => raw("302 Found", &[("Location", "/new")], &[]),
        _ => raw("200 OK", &[("Cache-Control", "max-age=60")], b"landed"),
    });
    let client = loopback_client();
    let old_url = format!("{}/old", server.base());
    assert_eq!(client.get(&old_url).await.expect("first").body, b"landed");
    assert_eq!(client.get(&old_url).await.expect("second").body, b"landed");
    assert_eq!(
        path_count(&server, "/old"),
        2,
        "the 302 hop is fetched each time"
    );
    assert_eq!(
        path_count(&server, "/new"),
        1,
        "the target serves from cache"
    );
}

#[tokio::test]
async fn disabling_the_cache_and_tiny_budgets_never_store() {
    let server = start_bytes(|_| {
        raw(
            "200 OK",
            &[("Cache-Control", "max-age=60")],
            b"body-body-body",
        )
    });
    let url = format!("{}/page", server.base());

    let mut disabled = loopback_client();
    disabled.set_http_cache(None);
    disabled.get(&url).await.expect("first");
    disabled.get(&url).await.expect("second");
    assert_eq!(path_count(&server, "/page"), 2);

    let mut tiny = loopback_client();
    tiny.set_http_cache(Some(Arc::new(HttpCache::with_max_bytes(64))));
    tiny.get(&url).await.expect("third");
    tiny.get(&url).await.expect("fourth");
    assert_eq!(path_count(&server, "/page"), 4);
}

// --- Review round on PR #211: Vary on wire headers, 304
// cookie application, decode-failure poisoning, and the CORS
// preflight gate on fresh cache hits. ---

#[tokio::test]
async fn vary_referer_selects_by_the_referer_actually_sent() {
    let server = start_bytes(|request| {
        let referer = request.header("referer").unwrap_or("none");
        let body = format!("referer:{referer}");
        raw(
            "200 OK",
            &[("Cache-Control", "max-age=60"), ("Vary", "Referer")],
            body.as_bytes(),
        )
    });
    let url = format!("{}/widget", server.base());
    let client = loopback_client();
    // Two pages of one top-level site load the same URL:
    // same cache partition, distinct wire Referers.
    client.set_security_context(Some(doc_context("http://a.test/one", CspFetchKind::Img)));
    let one = client.get(&url).await.expect("from /one");
    assert_eq!(one.body, b"referer:http://a.test/one");
    client.set_security_context(Some(doc_context("http://a.test/two", CspFetchKind::Img)));
    let two = client.get(&url).await.expect("from /two");
    assert_eq!(
        two.body, b"referer:http://a.test/two",
        "the /one variant must not serve a /two load"
    );
    assert_eq!(path_count(&server, "/widget"), 2, "the /two load fetched");
    client.set_security_context(Some(doc_context("http://a.test/one", CspFetchKind::Img)));
    let one_again = client.get(&url).await.expect("from /one again");
    assert_eq!(one_again.body, b"referer:http://a.test/one");
    assert_eq!(
        path_count(&server, "/widget"),
        2,
        "the /one variant serves from cache"
    );
}

#[tokio::test]
async fn vary_referer_selects_on_the_streaming_path_too() {
    let server = start_bytes(|request| {
        let referer = request.header("referer").unwrap_or("none");
        let body = format!("referer:{referer}");
        raw(
            "200 OK",
            &[("Cache-Control", "max-age=60"), ("Vary", "Referer")],
            body.as_bytes(),
        )
    });
    let url = format!("{}/widget", server.base());
    let client = loopback_client();
    client.set_security_context(Some(doc_context("http://a.test/one", CspFetchKind::Img)));
    let one = client
        .get_streaming(&url)
        .await
        .expect("stream from /one")
        .collect()
        .await
        .expect("collect /one");
    assert_eq!(one.body, b"referer:http://a.test/one");
    client.set_security_context(Some(doc_context("http://a.test/two", CspFetchKind::Img)));
    let two = client
        .get_streaming(&url)
        .await
        .expect("stream from /two")
        .collect()
        .await
        .expect("collect /two");
    assert_eq!(two.body, b"referer:http://a.test/two");
    assert_eq!(path_count(&server, "/widget"), 2);
}

#[tokio::test]
async fn vary_user_agent_selects_by_the_clients_user_agent() {
    let server = start_bytes(|request| {
        let agent = request.header("user-agent").unwrap_or("none");
        let body = format!("ua:{agent}");
        raw(
            "200 OK",
            &[("Cache-Control", "max-age=60"), ("Vary", "User-Agent")],
            body.as_bytes(),
        )
    });
    let url = format!("{}/page", server.base());
    let shared = Arc::new(HttpCache::new());
    let mut first = spiral_network::Client::with_user_agent(
        common::FixedResolver(std::net::IpAddr::from([127, 0, 0, 1])),
        "AgentOne",
    );
    first.set_http_cache(Some(Arc::clone(&shared)));
    let mut second = spiral_network::Client::with_user_agent(
        common::FixedResolver(std::net::IpAddr::from([127, 0, 0, 1])),
        "AgentTwo",
    );
    second.set_http_cache(Some(shared));
    assert_eq!(
        first.get(&url).await.expect("AgentOne").body,
        b"ua:AgentOne"
    );
    assert_eq!(
        second.get(&url).await.expect("AgentTwo").body,
        b"ua:AgentTwo",
        "AgentOne's variant must not serve AgentTwo"
    );
    assert_eq!(path_count(&server, "/page"), 2);
    assert_eq!(
        first.get(&url).await.expect("AgentOne again").body,
        b"ua:AgentOne"
    );
    assert_eq!(
        path_count(&server, "/page"),
        2,
        "AgentOne's variant serves from the shared cache"
    );
}

/// The 304-cookie server: `/page` is revalidated with a
/// `Set-Cookie` refresh on the 304; `/echo` stores nothing,
/// so the cookie it arrives with is observable server-side.
fn cookie_304_server() -> TestServer {
    start_bytes(|request| match request.path.as_str() {
        "/page" => {
            if request.header("if-none-match") == Some("\"v1\"") {
                raw(
                    "304 Not Modified",
                    &[
                        ("Cache-Control", "max-age=60"),
                        ("ETag", "\"v1\""),
                        ("Set-Cookie", "session=two; Path=/"),
                    ],
                    &[],
                )
            } else {
                raw(
                    "200 OK",
                    &[
                        ("Cache-Control", "max-age=0"),
                        ("ETag", "\"v1\""),
                        ("Set-Cookie", "session=one; Path=/"),
                    ],
                    b"version-one",
                )
            }
        }
        _ => raw("200 OK", &[("Cache-Control", "no-store")], b"echoed"),
    })
}

#[tokio::test]
async fn revalidation_304_set_cookie_reaches_the_jar_buffered() {
    let server = cookie_304_server();
    let client = loopback_client();
    let page = format!("{}/page", server.base());
    assert_eq!(client.get(&page).await.expect("first").body, b"version-one");
    assert_eq!(client.cookie_count(), 1);
    assert_eq!(
        client.get(&page).await.expect("revalidated").body,
        b"version-one"
    );
    client
        .get(&format!("{}/echo", server.base()))
        .await
        .expect("echo fetch");
    let recorded = server.requests();
    let echo = recorded
        .iter()
        .rev()
        .find(|r| r.path == "/echo")
        .expect("echo seen");
    assert_eq!(
        echo.header("cookie"),
        Some("session=two"),
        "the 304's Set-Cookie replaced the stored one: {recorded:?}"
    );
}

#[tokio::test]
async fn revalidation_304_set_cookie_reaches_the_jar_streaming() {
    let server = cookie_304_server();
    let client = loopback_client();
    let page = format!("{}/page", server.base());
    let first = client
        .get_streaming(&page)
        .await
        .expect("stream opens")
        .collect()
        .await
        .expect("first collect");
    assert_eq!(first.body, b"version-one");
    let second = client
        .get_streaming(&page)
        .await
        .expect("revalidating stream opens")
        .collect()
        .await
        .expect("revalidated collect");
    assert_eq!(second.body, b"version-one");
    client
        .get(&format!("{}/echo", server.base()))
        .await
        .expect("echo fetch");
    let recorded = server.requests();
    let echo = recorded
        .iter()
        .rev()
        .find(|r| r.path == "/echo")
        .expect("echo seen");
    assert_eq!(echo.header("cookie"), Some("session=two"));
}

#[tokio::test]
async fn decode_failure_does_not_poison_the_cache() {
    let fixed = Arc::new(AtomicBool::new(false));
    let handler_fixed = Arc::clone(&fixed);
    let server = start_bytes(move |_| {
        if handler_fixed.load(Ordering::SeqCst) {
            raw("200 OK", &[("Cache-Control", "max-age=60")], b"fixed-body")
        } else {
            raw(
                "200 OK",
                &[
                    ("Cache-Control", "max-age=600"),
                    ("Content-Encoding", "gzip"),
                ],
                b"this is not gzip",
            )
        }
    });
    let url = format!("{}/page", server.base());
    let client = loopback_client();
    let err = client
        .get(&url)
        .await
        .map(|_| ())
        .expect_err("corrupt gzip must fail");
    assert!(err.to_string().contains("decoding"), "got: {err}");
    // The origin fixes its answer: the next GET must reach
    // the network again, not replay the failure from cache.
    fixed.store(true, Ordering::SeqCst);
    let healed = client.get(&url).await.expect("healed fetch");
    assert_eq!(healed.body, b"fixed-body");
    assert_eq!(path_count(&server, "/page"), 2, "the healed fetch dialled");
    // And the good answer caches normally.
    let cached = client.get(&url).await.expect("cached healed fetch");
    assert_eq!(cached.body, b"fixed-body");
    assert_eq!(path_count(&server, "/page"), 2);
}

/// A CORS server whose actual GET grants `http://example.com`
/// and is fresh-cacheable; its OPTIONS either grant
/// `X-Admin` (`grant`) or refuse by carrying no grants.
fn cors_cache_server(grant: bool) -> TestServer {
    start_bytes(move |request| {
        if request.method == "OPTIONS" {
            if grant {
                raw(
                    "204 No Content",
                    &[
                        ("Access-Control-Allow-Origin", "http://example.com"),
                        ("Access-Control-Allow-Methods", "GET"),
                        ("Access-Control-Allow-Headers", "x-admin"),
                    ],
                    &[],
                )
            } else {
                raw("200 OK", &[], &[])
            }
        } else {
            raw(
                "200 OK",
                &[
                    ("Cache-Control", "max-age=60"),
                    ("Access-Control-Allow-Origin", "http://example.com"),
                ],
                b"cors-data",
            )
        }
    })
}

#[tokio::test]
async fn fresh_cache_hit_still_runs_the_cors_preflight_gate() {
    let server = cors_cache_server(false);
    let client = loopback_client();
    client.set_security_context(Some(doc_context(
        "http://example.com/page",
        CspFetchKind::Connect,
    )));
    let url = format!("{}/data", server.base());
    // A simple CORS-mode GET stores the fresh entry.
    assert_eq!(
        client.get(&url).await.expect("simple first").body,
        b"cors-data"
    );
    // A non-simple GET to the same URL must preflight — and
    // this server refuses — even though the entry is fresh.
    let err = client
        .request_with_headers(
            "GET",
            &url,
            &[("x-admin".to_string(), "1".to_string())],
            &[],
        )
        .await
        .map(|_| ())
        .expect_err("refused preflight must fail the cache-riding fetch");
    assert!(
        err.to_string().contains("CORS preflight refused"),
        "got: {err}"
    );
    let recorded = server.requests();
    assert_eq!(
        recorded.iter().filter(|r| r.method == "OPTIONS").count(),
        1,
        "the preflight ran on the fresh hit: {recorded:?}"
    );
    assert_eq!(
        recorded.iter().filter(|r| r.method == "GET").count(),
        1,
        "no actual second GET was sent: {recorded:?}"
    );
}

#[tokio::test]
async fn fresh_cache_hit_serves_after_a_granted_preflight() {
    let server = cors_cache_server(true);
    let client = loopback_client();
    client.set_security_context(Some(doc_context(
        "http://example.com/page",
        CspFetchKind::Connect,
    )));
    let url = format!("{}/data", server.base());
    assert_eq!(
        client.get(&url).await.expect("simple first").body,
        b"cors-data"
    );
    let second = client
        .request_with_headers(
            "GET",
            &url,
            &[("x-admin".to_string(), "1".to_string())],
            &[],
        )
        .await
        .expect("granted preflight lets the cache serve");
    assert_eq!(second.body, b"cors-data");
    let recorded = server.requests();
    assert_eq!(
        recorded.iter().filter(|r| r.method == "OPTIONS").count(),
        1,
        "the preflight ran before the serve: {recorded:?}"
    );
    assert_eq!(
        recorded.iter().filter(|r| r.method == "GET").count(),
        1,
        "the serve itself came from cache: {recorded:?}"
    );
}

// --- Review round 2 on PR #211: standalone 304 storage,
// invalid `Expires`, streaming chain trailing garbage, and
// manual-mode redirect storage. ---

#[tokio::test]
async fn standalone_304_is_never_served_from_cache_buffered() {
    let server = start_bytes(|request| {
        if request.header("if-none-match") == Some("\"v1\"") {
            raw(
                "304 Not Modified",
                &[("Cache-Control", "max-age=60"), ("ETag", "\"v1\"")],
                &[],
            )
        } else {
            raw("200 OK", &[("Cache-Control", "max-age=60")], b"real-body")
        }
    });
    let url = format!("{}/page", server.base());
    let client = loopback_client();
    // A conditional GET against an empty cache draws a bare
    // 304; it must not become a cache entry.
    let first = client
        .request_with_headers(
            "GET",
            &url,
            &[("if-none-match".to_string(), "\"v1\"".to_string())],
            &[],
        )
        .await
        .expect("conditional fetch answers 304");
    assert_eq!(first.status, 304);
    // The next plain GET reaches the server and returns the
    // real representation, not the cached 304.
    let second = client.get(&url).await.expect("plain fetch");
    assert_eq!(second.status, 200);
    assert_eq!(second.body, b"real-body");
    assert_eq!(path_count(&server, "/page"), 2);
    let third = client.get(&url).await.expect("cached real body");
    assert_eq!(third.body, b"real-body");
    assert_eq!(path_count(&server, "/page"), 2);
}

#[tokio::test]
async fn standalone_304_is_never_served_from_cache_streaming() {
    let hits = Arc::new(AtomicUsize::new(0));
    let handler_hits = Arc::clone(&hits);
    let server = start_bytes(move |_| {
        if handler_hits.fetch_add(1, Ordering::SeqCst) == 0 {
            raw(
                "304 Not Modified",
                &[("Cache-Control", "max-age=60"), ("ETag", "\"v1\"")],
                &[],
            )
        } else {
            raw("200 OK", &[("Cache-Control", "max-age=60")], b"real-body")
        }
    });
    let url = format!("{}/page", server.base());
    let client = loopback_client();
    let first = client
        .get_streaming(&url)
        .await
        .expect("first stream opens")
        .collect()
        .await
        .expect("first collect");
    assert_eq!(first.status, 304);
    let second = client
        .get_streaming(&url)
        .await
        .expect("second stream opens")
        .collect()
        .await
        .expect("second collect");
    assert_eq!(second.status, 200);
    assert_eq!(second.body, b"real-body");
    assert_eq!(path_count(&server, "/page"), 2);
}

#[tokio::test]
async fn invalid_expires_is_already_expired_despite_last_modified() {
    let server = start_bytes(|request| {
        let (expires, body) = match request.path.as_str() {
            "/zero" => ("0", b"zero-body".as_slice()),
            _ => ("not a date", b"garbage-body".as_slice()),
        };
        raw(
            "200 OK",
            &[
                ("Expires", expires),
                ("Last-Modified", "Tue, 14 Nov 2023 22:13:20 GMT"),
            ],
            body,
        )
    });
    let client = loopback_client();
    for (path, body) in [
        ("/zero", b"zero-body".as_slice()),
        ("/garbage", b"garbage-body".as_slice()),
    ] {
        let url = format!("{}{path}", server.base());
        assert_eq!(client.get(&url).await.expect("first fetch").body, body);
        assert_eq!(
            client.get(&url).await.expect("second fetch").body,
            body,
            "{path} must not serve fresh from the heuristic"
        );
        assert_eq!(
            path_count(&server, path),
            2,
            "the {path} second fetch reached the server (stale, revalidated)"
        );
    }
}

#[tokio::test]
async fn chains_reject_garbage_inside_the_outer_encoding_on_both_paths() {
    // `Content-Encoding: br, gzip` with wire
    // `gzip(brotli(plaintext) || garbage)`: the buffered
    // path rejects at the inner Brotli stage; the streaming
    // path must reject too, even though the outer gzip
    // stage consumed the whole wire body.
    let mut inner = br(PLAIN);
    inner.extend_from_slice(b"GARBAGE");
    let wire = gz(&inner);
    let server =
        start_bytes(move |_| raw("200 OK", &[("Content-Encoding", "br, gzip")], &wire.clone()));
    let url = format!("{}/page", server.base());
    let client = loopback_client();
    let err = client
        .get(&url)
        .await
        .map(|_| ())
        .expect_err("buffered chain garbage must fail");
    assert!(err.to_string().contains("trailing"), "got: {err}");
    let err = client
        .get_streaming(&url)
        .await
        .expect("stream opens")
        .collect()
        .await
        .map(|_| ())
        .expect_err("streaming chain garbage must fail");
    assert!(err.to_string().contains("trailing"), "got: {err}");
}

fn manual_redirect_server() -> TestServer {
    start_bytes(|request| match request.path.as_str() {
        "/old301" => raw(
            "301 Moved Permanently",
            &[("Location", "/new"), ("Cache-Control", "max-age=60")],
            &[],
        ),
        "/old302" => raw(
            "302 Found",
            &[("Location", "/new"), ("Cache-Control", "max-age=60")],
            &[],
        ),
        _ => raw("200 OK", &[("Cache-Control", "max-age=60")], b"landed"),
    })
}

#[tokio::test]
async fn manual_mode_redirects_are_fetched_live_buffered() {
    let server = manual_redirect_server();
    let mut client = loopback_client();
    // The renderer's navigation shape: no redirect budget.
    client.set_max_redirects(0);
    for (path, status) in [("/old301", 301u16), ("/old302", 302u16)] {
        let url = format!("{}{path}", server.base());
        let first = client.get(&url).await.expect("first manual redirect");
        assert_eq!(first.status, status);
        assert_eq!(
            first.headers.get("location").map(String::as_str),
            Some("/new")
        );
        let second = client.get(&url).await.expect("second manual redirect");
        assert_eq!(second.status, status);
        assert_eq!(
            path_count(&server, path),
            2,
            "the {path} hop is fetched live each time"
        );
    }
    assert_eq!(path_count(&server, "/new"), 0, "manual mode never follows");
}

#[tokio::test]
async fn manual_mode_redirects_are_fetched_live_streaming() {
    let server = manual_redirect_server();
    let mut client = loopback_client();
    client.set_max_redirects(0);
    let url = format!("{}/old301", server.base());
    let first = client
        .get_streaming(&url)
        .await
        .expect("first stream opens")
        .collect()
        .await
        .expect("first collect");
    assert_eq!(first.status, 301);
    let second = client
        .get_streaming(&url)
        .await
        .expect("second stream opens")
        .collect()
        .await
        .expect("second collect");
    assert_eq!(second.status, 301);
    assert_eq!(
        path_count(&server, "/old301"),
        2,
        "the streaming manual-mode hop is fetched live each time"
    );
}

#[tokio::test]
async fn cache_serves_strip_set_cookie() {
    let server = start_bytes(|_| {
        raw(
            "200 OK",
            &[
                ("Cache-Control", "max-age=60"),
                ("Set-Cookie", "session=abc; Path=/"),
            ],
            b"cookie-body",
        )
    });
    let url = format!("{}/page", server.base());
    let client = loopback_client();
    let first = client.get(&url).await.expect("live fetch");
    assert_eq!(
        first.headers.get("set-cookie").map(String::as_str),
        Some("session=abc; Path=/"),
        "the live answer carries its Set-Cookie"
    );
    let second = client.get(&url).await.expect("cache serve");
    assert_eq!(second.body, b"cookie-body");
    assert!(
        !second.headers.contains_key("set-cookie"),
        "the cache serve must not replay Set-Cookie: {:?}",
        second.headers
    );
    assert_eq!(path_count(&server, "/page"), 1);
}
