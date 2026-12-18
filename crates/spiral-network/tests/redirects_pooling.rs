//! M2-10 integration tests: redirects, pooling, streaming.
//!
//! All servers are loopback threads from `tests/common`; the
//! client resolver is pinned to 127.0.0.1, so no external network
//! is touched.

mod common;

use std::sync::Arc;

use common::{loopback_client, ok, redirect, start};
use spiral_network::{ConnectionPool, PoolKey};

#[tokio::test]
async fn follows_redirect_to_final_body() {
    let server = start(|req| match req.path.as_str() {
        "/a" => redirect("/b"),
        "/b" => ok("landed"),
        _ => ok("unexpected"),
    });
    let response = loopback_client()
        .get(&format!("{}/a", server.base()))
        .await
        .expect("redirect followed");
    assert_eq!(response.status, 200);
    assert_eq!(response.body, b"landed");
    assert_eq!(server.paths(), vec!["/a".to_string(), "/b".to_string()]);
}

#[tokio::test]
async fn relative_redirect_resolves_against_current_url() {
    let server = start(|req| match req.path.as_str() {
        "/dir/page" => redirect("next"),
        "/dir/next" => ok("relative"),
        _ => ok("unexpected"),
    });
    let response = loopback_client()
        .get(&format!("{}/dir/page", server.base()))
        .await
        .expect("relative redirect");
    assert_eq!(response.body, b"relative");
    assert_eq!(
        server.paths(),
        vec!["/dir/page".to_string(), "/dir/next".to_string()]
    );
}

#[tokio::test]
async fn post_301_rewrites_to_get_without_body() {
    let server = start(|req| match req.path.as_str() {
        "/old" => "HTTP/1.1 301 Moved Permanently\r\nLocation: /new\r\nContent-Length: 0\r\n\r\n"
            .to_string(),
        "/new" => ok(&format!(
            "{}:{}",
            req.method,
            String::from_utf8_lossy(&req.body)
        )),
        _ => ok("unexpected"),
    });
    let response = loopback_client()
        .post(&format!("{}/old", server.base()), b"payload")
        .await
        .expect("301 followed");
    assert_eq!(response.body, b"GET:");
    let second = &server.requests()[1];
    assert_eq!(second.method, "GET");
    assert!(second.body.is_empty());
}

#[tokio::test]
async fn post_307_replays_method_and_body() {
    let server = start(|req| match req.path.as_str() {
        "/old" => {
            "HTTP/1.1 307 Temporary Redirect\r\nLocation: /target\r\nContent-Length: 0\r\n\r\n"
                .to_string()
        }
        "/target" => ok(&format!(
            "{}:{}",
            req.method,
            String::from_utf8_lossy(&req.body)
        )),
        _ => ok("unexpected"),
    });
    let response = loopback_client()
        .post(&format!("{}/old", server.base()), b"payload")
        .await
        .expect("307 followed");
    assert_eq!(response.body, b"POST:payload");
}

#[tokio::test]
async fn redirect_loop_hits_max_five_and_errors() {
    let server = start(|_| redirect("/loop"));
    let client = loopback_client();
    assert_eq!(client.max_redirects(), 5);
    let result = client.get(&format!("{}/loop", server.base())).await;
    let msg = result.err().expect("loop must error").to_string();
    assert!(msg.contains("too many redirects"), "got: {msg}");
    // Initial request + 5 followed redirects = 6 wire requests;
    // the 6th response's redirect is refused.
    assert_eq!(server.paths().len(), 6);
}

#[tokio::test]
async fn max_redirects_zero_disables_following() {
    let server = start(|req| match req.path.as_str() {
        "/a" => redirect("/b"),
        _ => ok("b"),
    });
    let mut client = loopback_client();
    client.set_max_redirects(0);
    let response = client
        .get(&format!("{}/a", server.base()))
        .await
        .expect("302 returned faithfully when following disabled");
    assert_eq!(response.status, 302);
    assert_eq!(server.paths(), vec!["/a".to_string()]);
}

#[tokio::test]
async fn redirect_to_filtered_host_is_blocked() {
    use spiral_filter::Filter;
    let server = start(|req| match req.path.as_str() {
        "/a" => redirect("http://doubleclick.net/ad"),
        _ => ok("unexpected"),
    });
    let mut client = loopback_client();
    client.set_filter(Some(Box::new(Filter::with_default_policy())));
    let result = client.get(&format!("{}/a", server.base())).await;
    let msg = result
        .err()
        .expect("redirect to tracker blocked")
        .to_string();
    assert!(msg.contains("blocked by filter"), "got: {msg}");
}

#[tokio::test]
async fn connections_are_pooled_per_origin() {
    let server = start(|_| ok("x"));
    let client = loopback_client();
    for _ in 0..3 {
        let response = client
            .get(&format!("{}/", server.base()))
            .await
            .expect("pooled request");
        assert_eq!(response.body, b"x");
    }
    assert_eq!(server.accept_count(), 1, "three requests, one connection");
    let key = PoolKey::new("http", "127.0.0.1", server.port);
    assert_eq!(client.connection_pool().idle_count(&key), 1);
}

#[tokio::test]
async fn disabled_pool_dials_per_request() {
    let server = start(|_| ok("x"));
    let mut client = loopback_client();
    client.set_connection_pool(Arc::new(ConnectionPool::with_max_idle(0)));
    for _ in 0..2 {
        client
            .get(&format!("{}/", server.base()))
            .await
            .expect("unpooled request");
    }
    assert_eq!(server.accept_count(), 2);
}

#[tokio::test]
async fn streaming_body_chunks_and_final_url_after_redirect() {
    let server = start(|req| match req.path.as_str() {
        "/redir" => redirect("/stream"),
        "/stream" => {
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nContent-Type: text/plain\r\n\r\n\
             5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n"
                .to_string()
        }
        _ => ok("unexpected"),
    });
    let mut streamed = loopback_client()
        .get_streaming(&format!("{}/redir", server.base()))
        .await
        .expect("streaming response");
    assert_eq!(streamed.status(), 200);
    assert!(
        streamed.final_url().ends_with("/stream"),
        "{}",
        streamed.final_url()
    );
    let mut collected = Vec::new();
    let mut chunks = 0usize;
    while let Some(chunk) = streamed.next_chunk().await.expect("chunk") {
        chunks += 1;
        collected.extend_from_slice(&chunk);
    }
    assert!(chunks >= 1);
    assert_eq!(collected, b"hello world");
}

#[tokio::test]
async fn streaming_collect_returns_http_response() {
    let server = start(|_| ok("buffered via stream"));
    let streamed = loopback_client()
        .get_streaming(&format!("{}/anything", server.base()))
        .await
        .expect("streaming response");
    let response = streamed.collect().await.expect("collected");
    assert_eq!(response.status, 200);
    assert_eq!(response.body, b"buffered via stream");
}

#[tokio::test]
async fn post_chunks_sends_multi_chunk_body() {
    let server = start(|req| {
        ok(&format!(
            "{}:{}",
            req.method,
            String::from_utf8_lossy(&req.body)
        ))
    });
    let response = loopback_client()
        .post_chunks(&format!("{}/echo", server.base()), &[b"ab", b"", b"cde"])
        .await
        .expect("chunked post");
    assert_eq!(response.body, b"POST:abcde");
    let recorded = &server.requests()[0];
    assert_eq!(recorded.header("content-length").expect("length set"), "5");
}

#[tokio::test]
async fn generic_request_method() {
    let server = start(|req| ok(&req.method));
    let client = loopback_client();
    let response = client
        .request("PUT", &format!("{}/thing", server.base()), b"data")
        .await
        .expect("PUT");
    assert_eq!(response.body, b"PUT");
    let bad = client
        .request("GE T", &format!("{}/thing", server.base()), b"")
        .await;
    assert!(bad.is_err(), "invalid method name must be rejected");
}
