//! Integration proof for the M1-03 vertical slice.
//!
//! Each test serves a fixture page from a loopback HTTP server bound
//! to `127.0.0.1` on an ephemeral port, runs the full pipeline
//! (fetch → filter → parse → layout → paint → PNG) through the
//! library surface, and asserts on the PNG bytes:
//!
//! - file exists and starts with the PNG signature,
//! - output is non-empty,
//! - two different fixture pages render different PNG bytes,
//! - re-running the same fixture is byte-identical.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;

use spiral_browser::{
    fetch_and_render, render_html, SliceError, SliceOutput, SliceResult, DEFAULT_SLICE_RENDER_PATH,
};

const ALPHA_HTML: &str = include_str!("fixtures/alpha.html");
const BETA_HTML: &str = include_str!("fixtures/beta.html");

fn png_signature() -> &'static [u8; 8] {
    &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]
}

/// Serve `html` once from loopback and return its URL.
fn serve_once(html: &'static str) -> String {
    let body = html.as_bytes();
    let mut response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    response.push_str(html);
    let response: &'static str = Box::leak(response.into_boxed_str());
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
    format!("http://127.0.0.1:{port}/")
}

fn sha256_hex(bytes: &[u8]) -> String {
    // Small self-contained FNV-1a digest used only to print sizes/hashes
    // in test output; equality assertions compare bytes directly.
    let mut hash: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{hash:016x}")
}

/// Compile-time consumer check: the slice result/output types are part
/// of the public surface integration tests compile against.
fn _check_slice_types(output: SliceOutput) -> SliceResult<()> {
    assert!(output.status >= 100);
    Ok(())
}

#[test]
fn default_slice_render_path_is_under_target() {
    assert!(
        DEFAULT_SLICE_RENDER_PATH.starts_with("target/"),
        "got: {DEFAULT_SLICE_RENDER_PATH}"
    );
}

#[tokio::test]
async fn slice_fetch_failure_is_typed_error() {
    // A port nothing listens on surfaces as a typed SliceError, not a
    // panic or a fabricated render.
    let port = {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind probe");
        listener.local_addr().expect("local addr").port()
    };
    let url = format!("http://127.0.0.1:{port}/");
    let result = fetch_and_render(&url).await;
    match result {
        Err(SliceError::Network(_)) => {}
        other => panic!(
            "expected SliceError::Network, got status={:?}",
            other.map(|o| o.status)
        ),
    }
}

#[tokio::test]
async fn slice_png_signature_and_nonempty() {
    let url = serve_once(ALPHA_HTML);
    let output = fetch_and_render(&url).await.expect("slice render");
    assert_eq!(output.status, 200);
    assert!(!output.png.is_empty(), "PNG must be non-empty");
    assert_eq!(&output.png[0..8], png_signature());
    assert!(output.op_count > 0, "display list must have ops");
    eprintln!(
        "alpha: {} bytes fnv={} ops={}",
        output.png.len(),
        sha256_hex(&output.png),
        output.op_count
    );
}

#[tokio::test]
async fn slice_png_differs_between_pages() {
    let alpha_url = serve_once(ALPHA_HTML);
    let beta_url = serve_once(BETA_HTML);
    let alpha = fetch_and_render(&alpha_url).await.expect("alpha render");
    let beta = fetch_and_render(&beta_url).await.expect("beta render");
    assert_ne!(
        alpha.png, beta.png,
        "different fixture pages must render different PNGs"
    );
    eprintln!(
        "alpha {} bytes fnv={}; beta {} bytes fnv={}",
        alpha.png.len(),
        sha256_hex(&alpha.png),
        beta.png.len(),
        sha256_hex(&beta.png)
    );
}

#[tokio::test]
async fn slice_png_byte_identical_across_reruns() {
    let url1 = serve_once(ALPHA_HTML);
    let url2 = serve_once(ALPHA_HTML);
    let first = fetch_and_render(&url1).await.expect("first render");
    let second = fetch_and_render(&url2).await.expect("second render");
    assert_eq!(
        first.png, second.png,
        "same fixture must render byte-identical PNGs"
    );
}

#[tokio::test]
async fn slice_render_html_path_matches_fetch_path() {
    // The fetch-free core renders the same bytes as the fetched path
    // for identical input — proves parse/layout/paint/render is the
    // same code in both modes.
    let url = serve_once(ALPHA_HTML);
    let via_fetch = fetch_and_render(&url).await.expect("fetch render");
    let via_render = render_html(ALPHA_HTML, "http://fixture/").expect("render_html");
    assert_eq!(via_fetch.png, via_render.png);
}

#[tokio::test]
async fn slice_writes_png_file() {
    let url = serve_once(BETA_HTML);
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/out");
    std::fs::create_dir_all(&dir).expect("create out dir");
    let path = dir.join("beta-slice.png");
    let _ = std::fs::remove_file(&path);
    let written = spiral_browser::fetch_render_and_write(&url, &path)
        .await
        .expect("fetch_render_and_write");
    assert_eq!(written, path);
    let bytes = std::fs::read(&path).expect("read written PNG");
    assert!(!bytes.is_empty());
    assert_eq!(&bytes[0..8], png_signature());
    eprintln!(
        "beta file: {} bytes fnv={}",
        bytes.len(),
        sha256_hex(&bytes)
    );
}
