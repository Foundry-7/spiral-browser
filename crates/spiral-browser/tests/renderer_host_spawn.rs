//! Integration test: per-site renderer process spawn and routing.
//!
//! Spawns the real `spiral-renderer` binary through
//! `RendererHost` and drives it over the IPC socket: handshake,
//! navigation completion with a real rendered frame, same-site
//! reuse, cross-site spawn, trusted-host sharing, bounded-queue
//! backpressure, and last-tab-close process teardown. Pages come
//! from loopback fixture servers, so the renderer's fetch path
//! is exercised end to end without leaving the machine.

#![cfg(any(unix, windows))]

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::time::Duration;

use spiral_browser::{EnsureOutcome, RendererHost, OUTBOUND_CAPACITY};
use spiral_core::{BrowserToRenderer, IPCMessage, RendererToBrowser, TabId};

const FIXTURE_HTML: &str = "<html><head><title>Spin Fixture</title></head>\
    <body style=\"background-color: #3366cc\"><h1>Hi</h1></body></html>";

/// A one-page loopback HTTP server on an ephemeral port. Each
/// accepted connection gets the fixture page and a close, which
/// is all the renderer's client needs.
struct FixtureServer {
    port: u16,
}

impl FixtureServer {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind fixture server");
        let port = listener.local_addr().expect("fixture addr").port();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                // Read the request headers (GET: no body follows).
                let mut buf = [0u8; 4096];
                let mut received: Vec<u8> = Vec::new();
                let mut header_done = false;
                while !header_done {
                    match stream.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            received.extend_from_slice(&buf[..n]);
                            header_done = received.windows(4).any(|w| w == b"\r\n\r\n");
                        }
                    }
                }
                let response = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: text/html\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                    FIXTURE_HTML.len(),
                    FIXTURE_HTML
                );
                let _ = stream.write_all(response.as_bytes());
            }
        });
        Self { port }
    }

    fn url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}{path}", self.port)
    }

    fn site(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }
}

struct RuntimeDir {
    dir: PathBuf,
}

impl RuntimeDir {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("sr-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self { dir }
    }
}

impl Drop for RuntimeDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

async fn next_with_timeout(host: &mut RendererHost, site: &str) -> IPCMessage {
    tokio::time::timeout(Duration::from_secs(15), host.next_message(site))
        .await
        .expect("timed out waiting for renderer message")
        .expect("renderer channel closed")
}

/// Read one message and assert it is the rendered frame for
/// `tab_id` at `url` with the fixture title and styled pixels.
async fn expect_frame(host: &mut RendererHost, site: &str, tab_id: TabId, url: &str) {
    let msg = next_with_timeout(host, site).await;
    match msg {
        IPCMessage::RendererToBrowser(RendererToBrowser::Frame {
            tab_id: got_tab,
            url: got_url,
            title,
            width,
            height,
            rgba,
            ..
        }) => {
            assert_eq!(got_tab, tab_id);
            assert_eq!(got_url, url);
            assert_eq!(title, "Spin Fixture");
            assert_eq!((width, height), (1024, 768));
            assert_eq!(rgba.len(), 1024 * 768 * 4);
            // The body's inline background must reach the pixels:
            // proof this frame was really rasterised, not echoed.
            let has_blue = rgba.as_chunks::<4>().0.contains(&[0x33, 0x66, 0xcc, 255]);
            assert!(has_blue, "frame carries no styled background pixel");
        }
        other => panic!("expected Frame, got {other:?}"),
    }
}

async fn expect_complete(host: &mut RendererHost, site: &str, tab_id: TabId, url: &str) {
    let msg = next_with_timeout(host, site).await;
    match msg {
        IPCMessage::RendererToBrowser(RendererToBrowser::NavigateComplete {
            tab_id: got_tab,
            url: got_url,
            title,
        }) => {
            assert_eq!(got_tab, tab_id);
            assert_eq!(got_url, url);
            assert_eq!(title, "Spin Fixture");
        }
        other => panic!("expected NavigateComplete, got {other:?}"),
    }
}

#[tokio::test]
async fn per_site_spawn_reuse_and_teardown() {
    let runtime = RuntimeDir::new();
    let server_a = FixtureServer::start();
    let server_b = FixtureServer::start();
    let program = env!("CARGO_BIN_EXE_spiral-renderer");
    let mut host = RendererHost::new(
        program,
        &runtime.dir,
        vec!["trusted.example".to_string()],
        None,
    )
    .unwrap();

    let tab_a = TabId(1);
    let tab_b = TabId(2);
    let tab_c = TabId(3);
    let tab_trusted = TabId(4);

    let url_a_first = server_a.url("/first");
    let url_a_second = server_a.url("/second");
    let url_b = server_b.url("/page");

    // First tab on a site spawns its process and handshakes.
    let outcome = host
        .ensure_renderer(tab_a, &url_a_first, (1024.0, 768.0))
        .await
        .unwrap();
    assert!(matches!(
        outcome,
        EnsureOutcome::Spawned { ref site, tab_id: tid } if site == &server_a.site() && tid == tab_a
    ));
    assert_eq!(host.renderer_count(), 1);
    // The renderer's greeting order is RendererReady, then the
    // rendered Frame, then NavigateComplete for the navigation.
    let first = next_with_timeout(&mut host, &server_a.site()).await;
    assert!(matches!(
        first,
        IPCMessage::RendererToBrowser(RendererToBrowser::RendererReady { tab_id }) if tab_id == tab_a
    ));
    expect_frame(&mut host, &server_a.site(), tab_a, &url_a_first).await;
    expect_complete(&mut host, &server_a.site(), tab_a, &url_a_first).await;

    // Second tab, same site: reuse, no new process.
    let outcome = host
        .ensure_renderer(tab_b, &url_a_second, (1024.0, 768.0))
        .await
        .unwrap();
    assert!(matches!(
        outcome,
        EnsureOutcome::Reused { tab_id, .. } if tab_id == tab_b
    ));
    assert_eq!(host.renderer_count(), 1);
    assert_eq!(host.site_for_tab(tab_b), Some(server_a.site().as_str()));
    expect_frame(&mut host, &server_a.site(), tab_b, &url_a_second).await;
    expect_complete(&mut host, &server_a.site(), tab_b, &url_a_second).await;

    // Different site (different port): a second process.
    let outcome = host
        .ensure_renderer(tab_c, &url_b, (1024.0, 768.0))
        .await
        .unwrap();
    assert!(matches!(outcome, EnsureOutcome::Spawned { .. }));
    assert_eq!(host.renderer_count(), 2);
    // Drain ready + frame + navigate-complete for tab_c.
    let _ = next_with_timeout(&mut host, &server_b.site()).await;
    expect_frame(&mut host, &server_b.site(), tab_c, &url_b).await;
    expect_complete(&mut host, &server_b.site(), tab_c, &url_b).await;

    // Trusted host: shared in-process, no spawn.
    let outcome = host
        .ensure_renderer(tab_trusted, "https://trusted.example/home", (1024.0, 768.0))
        .await
        .unwrap();
    assert!(matches!(
        outcome,
        EnsureOutcome::SharedTrusted { tab_id } if tab_id == tab_trusted
    ));
    assert_eq!(host.renderer_count(), 2);
    assert_eq!(host.site_for_tab(tab_trusted), None);

    // Bounded queue: filling it refuses more (backpressure), and
    // flush drains exactly what was queued. Each Reload answers
    // with a Frame + NavigateComplete pair.
    for _ in 0..OUTBOUND_CAPACITY {
        host.queue_message(
            tab_c,
            IPCMessage::BrowserToRenderer(BrowserToRenderer::Reload { tab_id: tab_c }),
        )
        .unwrap();
    }
    let refused = host.queue_message(
        tab_c,
        IPCMessage::BrowserToRenderer(BrowserToRenderer::Reload { tab_id: tab_c }),
    );
    assert!(refused.is_err(), "full outbound queue must refuse");
    let sent = host.flush(tab_c).await.unwrap();
    assert_eq!(sent, OUTBOUND_CAPACITY);
    for _ in 0..OUTBOUND_CAPACITY {
        expect_frame(&mut host, &server_b.site(), tab_c, &url_b).await;
        expect_complete(&mut host, &server_b.site(), tab_c, &url_b).await;
    }

    // Closing one of two same-site tabs keeps the process;
    // closing the last kills it.
    assert!(host.close_tab(tab_a).await.unwrap());
    assert_eq!(host.renderer_count(), 2);
    assert!(host.close_tab(tab_b).await.unwrap());
    assert_eq!(host.renderer_count(), 1);

    host.shutdown().await;
    assert_eq!(host.renderer_count(), 0);
}
