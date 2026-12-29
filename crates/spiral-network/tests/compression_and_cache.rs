//! Integration tests for M3-62 (ADR 0051): `Content-Encoding`
//! negotiation and transparent decode (gzip/deflate/brotli/
//! zstd, buffered and streaming, under a decompressed-size
//! limit) plus the RFC 9111 memory cache (freshness, ETag /
//! Last-Modified revalidation, `no-store`, `Vary`, and
//! `StorageKey` partitioning). Everything runs against the
//! loopback harness in `tests/common`; no external network.

mod common;

use std::io::Write;
use std::sync::Arc;

use common::{loopback_client, start, start_bytes, TestServer};
use spiral_network::{HttpCache, Origin};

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
