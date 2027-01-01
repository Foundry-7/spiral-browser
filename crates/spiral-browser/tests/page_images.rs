//! Integration test: page images load through the shared
//! subresource loader, decode in the renderer, and draw
//! sized by attributes, CSS or their natural size (M3-52),
//! with `srcset`/`sizes` candidate selection (M3-65).
//!
//! Drives the shell through real renderer processes against
//! a loopback server serving the committed 8x8 solid-red
//! fixtures from `spiral-imagedecoder` (PNG, JPEG, GIF,
//! WebP, JPEG XL, AVIF, SVG). Covered: every format
//! painting, attribute and CSS sizing with aspect ratio,
//! `alt` text when an image cannot load, CSS
//! `background-image`, `srcset` width/density selection
//! against `sizes` (media conditions, viewport units and
//! `calc()`), `src` fallback, and refusals by CSP
//! (`img-src`), SRI and the decoder's pre-allocation
//! dimension limits.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use spiral_browser::{fetch_and_render, fixture_by_name, ShellApp, WindowConfig};

type Pixel = [u8; 4];

/// `(content-type, bytes)` by served path, loaded once from
/// the imagedecoder fixture set.
fn fixtures() -> HashMap<&'static str, (&'static str, Vec<u8>)> {
    let dir = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../spiral-imagedecoder/tests/fixtures"
    );
    let load = |name: &str| std::fs::read(format!("{dir}/{name}")).expect("fixture reads");
    let mut map: HashMap<&'static str, (&'static str, Vec<u8>)> = HashMap::new();
    map.insert("/red.png", ("image/png", load("red.png")));
    map.insert("/red.jpg", ("image/jpeg", load("red.jpg")));
    map.insert("/red.gif", ("image/gif", load("red.gif")));
    map.insert("/red.webp", ("image/webp", load("red.webp")));
    map.insert("/red.jxl", ("image/jxl", load("red.jxl")));
    map.insert("/red.avif", ("image/avif", load("red.avif")));
    map.insert("/red.svg", ("image/svg+xml", load("red.svg")));
    map.insert("/sub/bg.png", ("image/png", load("red.png")));
    map.insert("/dir/pic.png", ("image/png", load("red.png")));
    map
}

/// A PNG signature + IHDR declaring 100000x100000 with an
/// empty IDAT/IEND after it: the decoder's dimension gate
/// must refuse it from the header alone.
fn oversized_png() -> Vec<u8> {
    let mut data = Vec::new();
    data.extend_from_slice(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
    data.extend_from_slice(&13u32.to_be_bytes());
    data.extend_from_slice(b"IHDR");
    data.extend_from_slice(&100_000u32.to_be_bytes());
    data.extend_from_slice(&100_000u32.to_be_bytes());
    data.extend_from_slice(&[8, 2, 0, 0, 0, 0x27, 0x30, 0x9C, 0x9F]);
    data.extend_from_slice(&0u32.to_be_bytes());
    data.extend_from_slice(b"IDAT");
    data.extend_from_slice(&[0x35, 0xAF, 0x06, 0x1E]);
    data.extend_from_slice(&0u32.to_be_bytes());
    data.extend_from_slice(b"IEND");
    data.extend_from_slice(&[0xAE, 0x42, 0x60, 0x82]);
    data
}

fn img_page(head: &str, body: &str) -> Vec<u8> {
    format!("<html><head><title>Images</title>{head}</head><body>{body}</body></html>").into_bytes()
}

/// An `<img>` whose `srcset` uses width descriptors and
/// whose `sizes` is a deep `calc()` expression (M3-65).
fn deep_calc_page(sizes: &str) -> Vec<u8> {
    img_page(
        "",
        &format!("<img srcset=\"/small.svg 400w, /large.svg 800w\" sizes=\"{sizes}\">"),
    )
}

/// `(status, extra headers, body)` for a path.
fn respond(
    path: &str,
    files: &HashMap<&'static str, (&'static str, Vec<u8>)>,
) -> (&'static str, String, Vec<u8>) {
    let ok = "200 OK";
    let html = "content-type: text/html\r\n".to_string();
    if let Some((content_type, bytes)) = files.get(path) {
        return (
            ok,
            format!("content-type: {content_type}\r\n"),
            bytes.clone(),
        );
    }
    match path {
        "/huge.png" => (
            ok,
            "content-type: image/png\r\n".to_string(),
            oversized_png(),
        ),
        "/page-png" => (ok, html, img_page("", "<img src=\"/red.png\">")),
        "/img-start" => (
            "302 Found",
            "location: /dir/img-page\r\n".to_string(),
            Vec::new(),
        ),
        "/dir/img-page" => (ok, html, img_page("", "<img src=\"pic.png\">")),
        "/pic.png" => (
            ok,
            "content-type: image/svg+xml\r\n".to_string(),
            b"<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"8\" height=\"8\">\
              <rect width=\"8\" height=\"8\" fill=\"#0000ff\"/></svg>"
                .to_vec(),
        ),
        "/page-jpeg" => (ok, html, img_page("", "<img src=\"/red.jpg\">")),
        "/page-gif" => (ok, html, img_page("", "<img src=\"/red.gif\">")),
        "/page-webp" => (ok, html, img_page("", "<img src=\"/red.webp\">")),
        "/page-jxl" => (ok, html, img_page("", "<img src=\"/red.jxl\">")),
        "/page-avif" => (ok, html, img_page("", "<img src=\"/red.avif\">")),
        "/page-svg" => (ok, html, img_page("", "<img src=\"/red.svg\">")),
        "/page-attrs" => (
            ok,
            html,
            img_page("", "<img src=\"/red.png\" width=\"20\" height=\"10\">"),
        ),
        "/page-css-width" => (
            ok,
            html,
            img_page(
                "<style>img { width: 16px; }</style>",
                "<img src=\"/red.png\">",
            ),
        ),
        "/page-alt" => (
            ok,
            html,
            img_page("", "<img src=\"/missing.png\" alt=\"Missing cat\">"),
        ),
        "/page-bg" => (
            ok,
            html,
            img_page(
                "",
                "<div style=\"background-image:url(&quot;/red.png&quot;);width:24px;height:24px\"></div>",
            ),
        ),
        "/page-bg-missing" => (
            ok,
            html,
            img_page(
                "",
                "<div style=\"background-image:url(&quot;/missing.png&quot;);width:24px;height:24px\"></div>",
            ),
        ),
        "/page-csp-img" => (
            ok,
            "content-type: text/html\r\ncontent-security-policy: img-src 'none'\r\n".to_string(),
            img_page("", "<img src=\"/red.png\">"),
        ),
        "/page-sri-bad" => (
            ok,
            html,
            img_page(
                "",
                "<img src=\"/red.png\" integrity=\"sha256-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=\">",
            ),
        ),
        "/sub/site.css" => (
            ok,
            "content-type: text/css\r\n".to_string(),
            b"div { background-image: url(\"bg.png\"); width: 24px; height: 24px; }".to_vec(),
        ),
        "/evil.svg" => {
            let href = concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../spiral-imagedecoder/tests/fixtures/red.png"
            );
            (
                ok,
                "content-type: image/svg+xml\r\n".to_string(),
                format!(
                    "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"8\" height=\"8\">\
                     <image href=\"{href}\" width=\"8\" height=\"8\"/></svg>"
                )
                .into_bytes(),
            )
        }
        "/page-bg-subdir" => (
            ok,
            html,
            img_page(
                "<link rel=\"stylesheet\" href=\"/sub/site.css\">",
                "<div></div>",
            ),
        ),
        "/page-svg-external" => (ok, html, img_page("", "<img src=\"/evil.svg\">")),
        "/page-maxwidth" => (
            ok,
            html,
            img_page(
                "<style>img { width: 2000px; height: auto; max-width: 100%; }</style>",
                "<div style=\"width:100px\"><img src=\"/red.png\"></div>",
            ),
        ),
        "/page-height-auto" => (
            ok,
            html,
            img_page(
                "",
                "<img src=\"/red.png\" width=\"20\" height=\"30\" style=\"height:auto\">",
            ),
        ),
        "/page-float-img" => (
            ok,
            html,
            img_page(
                "<style>img { max-width: 100%; }</style>",
                "<div style=\"float:left\"><img src=\"/red.png\"></div>",
            ),
        ),
        "/page-inline-block-img" => (
            ok,
            html,
            img_page(
                "<style>img { max-width: 100%; }</style>",
                "<div style=\"display:inline-block\"><img src=\"/red.png\"></div>",
            ),
        ),
        "/page-oversized" => (
            ok,
            html,
            img_page("", "<img src=\"/huge.png\" alt=\"Huge\">"),
        ),
        "/small.svg" => (
            ok,
            "content-type: image/svg+xml\r\n".to_string(),
            b"<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"8\" height=\"8\">\
              <rect width=\"8\" height=\"8\" fill=\"#ff0000\"/></svg>"
                .to_vec(),
        ),
        "/large.svg" => (
            ok,
            "content-type: image/svg+xml\r\n".to_string(),
            b"<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"32\" height=\"32\">\
              <rect width=\"32\" height=\"32\" fill=\"#0000ff\"/></svg>"
                .to_vec(),
        ),
        "/page-srcset-density" => (
            ok,
            html,
            img_page(
                "",
                "<img src=\"/red.png\" srcset=\"/small.svg 1x, /large.svg 2x\">",
            ),
        ),
        "/page-srcset-only" => (
            ok,
            html,
            img_page("", "<img srcset=\"/small.svg 1x\">"),
        ),
        "/page-srcset-sizes-wide" => (
            ok,
            html,
            img_page(
                "",
                "<img srcset=\"/small.svg 400w, /large.svg 800w\" sizes=\"600px\">",
            ),
        ),
        "/page-srcset-sizes-narrow" => (
            ok,
            html,
            img_page(
                "",
                "<img srcset=\"/small.svg 400w, /large.svg 800w\" sizes=\"300px\">",
            ),
        ),
        "/page-srcset-sizes-media" => (
            ok,
            html,
            img_page(
                "",
                "<img srcset=\"/small.svg 400w, /large.svg 800w\" \
                 sizes=\"(min-width: 600px) 300px, 600px\">",
            ),
        ),
        "/page-srcset-vw" => (
            ok,
            html,
            img_page(
                "",
                "<img srcset=\"/small.svg 400w, /large.svg 1600w\" sizes=\"50vw\">",
            ),
        ),
        "/page-srcset-calc" => (
            ok,
            html,
            img_page(
                "",
                "<img srcset=\"/small.svg 400w, /large.svg 800w\" sizes=\"calc(50vw - 212px)\">",
            ),
        ),
        "/page-srcset-deep-parens" => (
            ok,
            html,
            deep_calc_page(&format!(
                "calc({}300px{})",
                "(".repeat(4096),
                ")".repeat(4096)
            )),
        ),
        "/page-srcset-deep-nested" => (
            ok,
            html,
            deep_calc_page(&format!(
                "calc({}300px{})",
                "calc(".repeat(4096),
                ")".repeat(4096)
            )),
        ),
        "/page-srcset-deep-unary" => (
            ok,
            html,
            deep_calc_page(&format!("calc({}300px)", "+".repeat(4096))),
        ),
        "/page-srcset-fallback" => (
            ok,
            html,
            img_page(
                "",
                "<img src=\"/red.png\" srcset=\"/missing.png 0w, /other.png bogus\" alt=\"Fallback image\">",
            ),
        ),
        "/page-srcset-csp" => (
            ok,
            "content-type: text/html\r\ncontent-security-policy: img-src 'none'\r\n".to_string(),
            img_page("", "<img srcset=\"/small.svg 1x\" alt=\"Blocked srcset\">"),
        ),
        "/page-srcset-sri-bad" => (
            ok,
            html,
            img_page(
                "",
                "<img srcset=\"/small.svg 1x\" integrity=\"sha256-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=\" alt=\"Bad integrity\">",
            ),
        ),
        _ => ("404 Not Found", String::new(), Vec::new()),
    }
}

fn start_server() -> (u16, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let files = Arc::new(fixtures());
    let requests = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&requests);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
            let mut received = Vec::new();
            let mut buf = [0u8; 4096];
            while !received.windows(4).any(|w| w == b"\r\n\r\n") {
                match stream.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => received.extend_from_slice(&buf[..n]),
                }
            }
            let request = String::from_utf8_lossy(&received).into_owned();
            let path = request.split_whitespace().nth(1).unwrap_or("/").to_string();
            recorded.lock().expect("request log").push(path.clone());
            let (status, headers, body) = respond(&path, &files);
            let head = format!(
                "HTTP/1.1 {status}\r\n{headers}content-length: {}\r\nconnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(&body);
        }
    });
    (port, requests)
}

fn clear_requests(requests: &Arc<Mutex<Vec<String>>>) {
    requests.lock().expect("request log").clear();
}

fn recorded_paths(requests: &Arc<Mutex<Vec<String>>>) -> Vec<String> {
    requests.lock().expect("request log").clone()
}

fn url(port: u16, path: &str) -> String {
    format!("http://127.0.0.1:{port}{path}")
}

fn shell() -> ShellApp {
    ShellApp::new(
        WindowConfig {
            ephemeral: true,
            ..WindowConfig::default()
        },
        fixture_by_name("alpha").expect("alpha fixture"),
    )
    .expect("shell app")
}

fn settle(app: &mut ShellApp) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while app.navigation_in_flight() {
        let _ = app.poll_renderer();
        assert!(Instant::now() < deadline, "navigation did not settle");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn open(app: &mut ShellApp, port: u16, path: &str) {
    app.navigate_to(&url(port, path)).expect("navigate");
    settle(app);
    assert_eq!(app.navigation_error(), None, "{path}");
}

/// Bounding box `(min_x, min_y, max_x, max_y)` of pixels
/// matching `pred`, and its pixel count via the returned
/// flag in the obvious way (count is the caller via bbox
/// area checks only).
fn bbox_matching<F: Fn(Pixel) -> bool>(app: &ShellApp, pred: F) -> Option<(u32, u32, u32, u32)> {
    let frame = app.frame();
    let (width, height) = (frame.width(), frame.height());
    let mut bounds: Option<(u32, u32, u32, u32)> = None;
    for y in 0..height {
        for x in 0..width {
            let px = frame.pixels()[(y * width + x) as usize];
            if pred(px) {
                bounds = Some(match bounds {
                    None => (x, y, x, y),
                    Some((x0, y0, x1, y1)) => (x0.min(x), y0.min(y), x1.max(x), y1.max(y)),
                });
            }
        }
    }
    bounds
}

fn exact_red(px: Pixel) -> bool {
    px == [255, 0, 0, 255]
}

fn reddish(px: Pixel) -> bool {
    px[0] > 200 && px[1] < 80 && px[2] < 80 && px[3] == 255
}

fn bluish(px: Pixel) -> bool {
    px[2] > 200 && px[0] < 80 && px[1] < 80 && px[3] == 255
}

fn has_dark_text(app: &ShellApp) -> bool {
    bbox_matching(app, |px| px[0] < 100 && px[1] < 100 && px[2] < 100).is_some()
}

#[test]
fn every_format_draws() {
    let (port, _) = start_server();
    let mut app = shell();

    for path in ["/page-png", "/page-gif", "/page-webp", "/page-jxl"] {
        open(&mut app, port, path);
        let bounds = bbox_matching(&app, exact_red).expect(path);
        assert!(
            bounds.2 - bounds.0 >= 6 && bounds.3 - bounds.1 >= 6,
            "{path}: the 8x8 image drew, bbox {bounds:?}"
        );
    }

    for path in ["/page-jpeg", "/page-avif"] {
        open(&mut app, port, path);
        let bounds = bbox_matching(&app, reddish).expect(path);
        assert!(
            bounds.2 - bounds.0 >= 4 && bounds.3 - bounds.1 >= 4,
            "{path}: the 8x8 image drew, bbox {bounds:?}"
        );
    }

    open(&mut app, port, "/page-svg");
    let bounds = bbox_matching(&app, exact_red).expect("svg");
    assert!(
        bounds.2 - bounds.0 >= 6 && bounds.3 - bounds.1 >= 6,
        "svg: the 8x8 rect drew, bbox {bounds:?}"
    );
}

#[test]
fn images_size_from_attributes_and_css() {
    let (port, _) = start_server();
    let mut app = shell();

    open(&mut app, port, "/page-attrs");
    let (x0, y0, x1, y1) = bbox_matching(&app, exact_red).expect("attrs image");
    assert!(
        (x1 - x0 + 1) >= 18 && (x1 - x0 + 1) <= 22,
        "width attribute 20 honoured, bbox width {}",
        x1 - x0 + 1
    );
    assert!(
        (y1 - y0 + 1) >= 8 && (y1 - y0 + 1) <= 12,
        "height attribute 10 honoured, bbox height {}",
        y1 - y0 + 1
    );

    open(&mut app, port, "/page-css-width");
    let (x0, y0, x1, y1) = bbox_matching(&app, exact_red).expect("css-width image");
    assert!(
        (x1 - x0 + 1) >= 14 && (x1 - x0 + 1) <= 18,
        "CSS width 16 honoured, bbox width {}",
        x1 - x0 + 1
    );
    assert!(
        (y1 - y0 + 1) >= 14 && (y1 - y0 + 1) <= 18,
        "aspect ratio preserved (height follows), bbox height {}",
        y1 - y0 + 1
    );

    // `max-width: 100%` clamps the 2000px-wide image to its
    // 100px container AND scales the height with it
    // (review round 1: independent clamping distorted).
    open(&mut app, port, "/page-maxwidth");
    let (x0, y0, x1, y1) = bbox_matching(&app, exact_red).expect("max-width image");
    assert!(
        (x1 - x0 + 1) >= 90 && (x1 - x0 + 1) <= 110,
        "max-width clamps to the container, bbox width {}",
        x1 - x0 + 1
    );
    assert!(
        (y1 - y0 + 1) >= 90 && (y1 - y0 + 1) <= 110,
        "height followed the clamped width (ratio kept), bbox height {}",
        y1 - y0 + 1
    );

    // CSS `height: auto` overrides the height attribute:
    // width attribute 20 + square natural size -> 20 tall,
    // not the attribute's 30.
    open(&mut app, port, "/page-height-auto");
    let (_x0, y0, _x1, y1) = bbox_matching(&app, exact_red).expect("height-auto image");
    assert!(
        (y1 - y0 + 1) >= 16 && (y1 - y0 + 1) <= 24,
        "height:auto follows the ratio, not the attribute, bbox height {}",
        y1 - y0 + 1
    );

    // Shrink-to-fit wrappers (float, inline-block) must
    // size around the image's natural size, not collapse
    // to zero — with `max-width: 100%` of a zero-width
    // wrapper the image would vanish entirely (review
    // round 2).
    for path in ["/page-float-img", "/page-inline-block-img"] {
        open(&mut app, port, path);
        let bounds = bbox_matching(&app, exact_red).expect(path);
        assert!(
            bounds.2 - bounds.0 >= 4 && bounds.3 - bounds.1 >= 4,
            "{path}: the image drew at natural size, bbox {bounds:?}"
        );
    }
}

#[test]
fn srcset_selects_by_density_and_sizes() {
    let (port, requests) = start_server();
    let mut app = shell();

    // Density descriptors, with `src` present: at 1x the 1x
    // candidate wins, not `src`.
    clear_requests(&requests);
    open(&mut app, port, "/page-srcset-density");
    assert!(
        bbox_matching(&app, exact_red).is_some(),
        "the 1x density candidate draws"
    );
    assert!(
        bbox_matching(&app, bluish).is_none(),
        "the 2x candidate is not chosen at 1x"
    );
    let paths = recorded_paths(&requests);
    assert!(
        paths.iter().any(|path| path == "/small.svg"),
        "the 1x candidate was requested: {paths:?}"
    );
    assert!(
        !paths.iter().any(|path| path == "/large.svg"),
        "the 2x candidate was not requested: {paths:?}"
    );
    assert!(
        !paths.iter().any(|path| path == "/red.png"),
        "the src fallback was not requested: {paths:?}"
    );

    // A 2x device pixel ratio picks the 2x candidate.
    let mut hidpi = shell();
    hidpi.resize_to(1024.0, 768.0, 2.0);
    clear_requests(&requests);
    open(&mut hidpi, port, "/page-srcset-density");
    assert!(
        bbox_matching(&hidpi, bluish).is_some(),
        "the 2x density candidate draws at 2x"
    );
    assert!(
        bbox_matching(&hidpi, exact_red).is_none(),
        "the 1x candidate is not chosen at 2x"
    );
    let paths = recorded_paths(&requests);
    assert!(
        paths.iter().any(|path| path == "/large.svg"),
        "the 2x candidate was requested: {paths:?}"
    );
    assert!(
        !paths.iter().any(|path| path == "/small.svg"),
        "the 1x candidate was not requested: {paths:?}"
    );

    // A srcset-only image loads without any `src`.
    clear_requests(&requests);
    open(&mut app, port, "/page-srcset-only");
    assert!(
        bbox_matching(&app, exact_red).is_some(),
        "the srcset-only candidate draws"
    );
    let paths = recorded_paths(&requests);
    assert!(
        paths.iter().any(|path| path == "/small.svg"),
        "the srcset-only candidate was requested: {paths:?}"
    );

    // Width descriptors evaluate `sizes` against the
    // viewport: a 600px source size selects the 800w
    // candidate, a 300px one selects the 400w candidate,
    // and the chosen candidate's natural size drives
    // replaced sizing.
    clear_requests(&requests);
    open(&mut app, port, "/page-srcset-sizes-wide");
    let (x0, y0, x1, y1) = bbox_matching(&app, bluish).expect("the 800w candidate draws blue");
    assert!(
        (x1 - x0 + 1) >= 28 && (x1 - x0 + 1) <= 36 && (y1 - y0 + 1) >= 28 && (y1 - y0 + 1) <= 36,
        "the chosen candidate's 32px natural size drives replaced sizing, bbox {:?}",
        (x0, y0, x1, y1)
    );
    let paths = recorded_paths(&requests);
    assert!(
        paths.iter().any(|path| path == "/large.svg"),
        "the 800w candidate was requested: {paths:?}"
    );
    assert!(
        !paths.iter().any(|path| path == "/small.svg"),
        "the 400w candidate was not requested: {paths:?}"
    );

    clear_requests(&requests);
    open(&mut app, port, "/page-srcset-sizes-narrow");
    let bounds = bbox_matching(&app, exact_red).expect("the 400w candidate draws red");
    assert!(
        bounds.2 - bounds.0 >= 6 && bounds.3 - bounds.1 >= 6,
        "the chosen 8px candidate draws at its natural size, bbox {bounds:?}"
    );
    assert!(
        bbox_matching(&app, bluish).is_none(),
        "the 800w candidate is not chosen"
    );
    let paths = recorded_paths(&requests);
    assert!(
        paths.iter().any(|path| path == "/small.svg"),
        "the 400w candidate was requested: {paths:?}"
    );
    assert!(
        !paths.iter().any(|path| path == "/large.svg"),
        "the 800w candidate was not requested: {paths:?}"
    );

    // Media conditions in `sizes` evaluate against the
    // viewport, and `vw` units resolve against it too.
    clear_requests(&requests);
    open(&mut app, port, "/page-srcset-sizes-media");
    assert!(
        bbox_matching(&app, exact_red).is_some(),
        "a matching media condition selects the 400w candidate"
    );
    let paths = recorded_paths(&requests);
    assert!(
        paths.iter().any(|path| path == "/small.svg"),
        "the media-matched candidate was requested: {paths:?}"
    );
    assert!(
        !paths.iter().any(|path| path == "/large.svg"),
        "the non-matching candidate was not requested: {paths:?}"
    );

    clear_requests(&requests);
    open(&mut app, port, "/page-srcset-vw");
    assert!(
        bbox_matching(&app, bluish).is_some(),
        "the 50vw source size selects the 1600w candidate"
    );
    let paths = recorded_paths(&requests);
    assert!(
        paths.iter().any(|path| path == "/large.svg"),
        "the vw-selected candidate was requested: {paths:?}"
    );
    assert!(
        !paths.iter().any(|path| path == "/small.svg"),
        "the non-selected candidate was not requested: {paths:?}"
    );

    clear_requests(&requests);
    open(&mut app, port, "/page-srcset-calc");
    assert!(
        bbox_matching(&app, exact_red).is_some(),
        "the calc() source size selects the 400w candidate"
    );
    let paths = recorded_paths(&requests);
    assert!(
        paths.iter().any(|path| path == "/small.svg"),
        "the calc-selected candidate was requested: {paths:?}"
    );
    assert!(
        !paths.iter().any(|path| path == "/large.svg"),
        "the non-selected candidate was not requested: {paths:?}"
    );
}

#[test]
fn srcset_deep_calc_falls_back_without_overflow() {
    let (port, requests) = start_server();
    let mut app = shell();

    for path in [
        "/page-srcset-deep-parens",
        "/page-srcset-deep-nested",
        "/page-srcset-deep-unary",
    ] {
        clear_requests(&requests);
        open(&mut app, port, path);
        assert!(
            bbox_matching(&app, bluish).is_some(),
            "{path}: the default 100vw source size picks the 800w candidate"
        );
        assert!(
            bbox_matching(&app, exact_red).is_none(),
            "{path}: the 400w candidate is not chosen"
        );
        let paths = recorded_paths(&requests);
        assert!(
            paths.iter().any(|request| request == "/large.svg"),
            "{path}: the default-selected candidate was requested: {paths:?}"
        );
        assert!(
            !paths.iter().any(|request| request == "/small.svg"),
            "{path}: the deeply nested calc candidate was not requested: {paths:?}"
        );
    }
}

#[test]
fn srcset_falls_back_and_enforces_policies() {
    let (port, requests) = start_server();
    let mut app = shell();

    // An invalid srcset selects nothing: the `src` fallback
    // loads instead and the bad candidates are never fetched.
    clear_requests(&requests);
    open(&mut app, port, "/page-srcset-fallback");
    assert!(
        bbox_matching(&app, exact_red).is_some(),
        "the src fallback draws"
    );
    let paths = recorded_paths(&requests);
    assert!(
        paths.iter().any(|path| path == "/red.png"),
        "the src fallback was requested: {paths:?}"
    );
    assert!(
        !paths.iter().any(|path| path == "/missing.png")
            && !paths.iter().any(|path| path == "/other.png"),
        "invalid srcset candidates were not requested: {paths:?}"
    );

    // The chosen candidate takes the same policy checks as
    // `src`: CSP img-src and SRI.
    open(&mut app, port, "/page-srcset-csp");
    assert!(
        bbox_matching(&app, exact_red).is_none(),
        "img-src 'none' refuses the selected candidate"
    );
    assert!(
        has_dark_text(&app),
        "alt text draws for the refused candidate"
    );

    open(&mut app, port, "/page-srcset-sri-bad");
    assert!(
        bbox_matching(&app, exact_red).is_none(),
        "bad integrity refuses the selected candidate"
    );
    assert!(
        has_dark_text(&app),
        "alt text draws for the failed-integrity candidate"
    );
}

#[test]
fn alt_text_and_background_images() {
    let (port, _) = start_server();
    let mut app = shell();

    open(&mut app, port, "/page-alt");
    assert!(has_dark_text(&app), "alt text draws for a missing image");

    open(&mut app, port, "/page-bg");
    let bounds = bbox_matching(&app, exact_red).expect("background image");
    assert!(
        bounds.2 - bounds.0 < 10 && bounds.3 - bounds.1 < 10,
        "one natural-size tile at the origin, bbox {bounds:?} in a 24px box"
    );

    open(&mut app, port, "/page-bg-missing");
    assert!(
        bbox_matching(&app, exact_red).is_none(),
        "a missing background image draws nothing"
    );

    // A relative background URL in an external sheet
    // resolves against that sheet (`/sub/bg.png`), not the
    // document (review round 1).
    open(&mut app, port, "/page-bg-subdir");
    assert!(
        bbox_matching(&app, exact_red).is_some(),
        "the subdir sheet's relative background resolves"
    );
}

#[test]
fn refused_images_do_not_draw() {
    let (port, _) = start_server();
    let mut app = shell();

    open(&mut app, port, "/page-csp-img");
    assert!(
        bbox_matching(&app, exact_red).is_none(),
        "img-src 'none' refuses the fetch"
    );

    open(&mut app, port, "/page-sri-bad");
    assert!(
        bbox_matching(&app, exact_red).is_none(),
        "a mismatching integrity hash refuses the image"
    );

    open(&mut app, port, "/page-oversized");
    assert!(
        bbox_matching(&app, exact_red).is_none(),
        "the oversized header draws no image"
    );
    assert!(has_dark_text(&app), "alt text draws instead");

    // An SVG `<image href>` pointing at a local file path
    // must not be read and painted (review round 1).
    open(&mut app, port, "/page-svg-external");
    assert!(
        bbox_matching(&app, exact_red).is_none(),
        "the SVG's local-file image href is not read"
    );
}

fn png_has_exact_red(png: &[u8]) -> bool {
    let decoded = spiral_imagedecoder::ImageDecoder::new()
        .decode(png)
        .expect("PNG decodes");
    decoded
        .data
        .as_chunks::<4>()
        .0
        .iter()
        .any(|px| px[0] == 255 && px[1] == 0 && px[2] == 0)
}

fn png_has_exact_blue(png: &[u8]) -> bool {
    let decoded = spiral_imagedecoder::ImageDecoder::new()
        .decode(png)
        .expect("PNG decodes");
    decoded
        .data
        .as_chunks::<4>()
        .0
        .iter()
        .any(|px| px[0] == 0 && px[1] == 0 && px[2] == 255)
}

fn png_has_dark_ink(png: &[u8]) -> bool {
    let decoded = spiral_imagedecoder::ImageDecoder::new()
        .decode(png)
        .expect("PNG decodes");
    decoded
        .data
        .as_chunks::<4>()
        .0
        .iter()
        .any(|px| px[0] < 100 && px[1] < 100 && px[2] < 100)
}

#[tokio::test]
async fn png_slice_loads_page_images_through_the_shared_path() {
    let (port, _) = start_server();

    let png = fetch_and_render(&url(port, "/page-png"))
        .await
        .expect("slice renders /page-png")
        .png;
    assert!(png_has_exact_red(&png), "the slice draws <img src>");

    let attr = fetch_and_render(&url(port, "/page-attrs"))
        .await
        .expect("slice renders /page-attrs")
        .png;
    assert!(png_has_exact_red(&attr), "the slice sizes an <img>");

    let background = fetch_and_render(&url(port, "/page-bg"))
        .await
        .expect("slice renders /page-bg")
        .png;
    assert!(
        png_has_exact_red(&background),
        "the slice draws a CSS background-image"
    );

    let blocked = fetch_and_render(&url(port, "/page-csp-img"))
        .await
        .expect("slice renders /page-csp-img")
        .png;
    assert!(
        !png_has_exact_red(&blocked),
        "the slice refuses an image the document CSP blocks"
    );

    let sri = fetch_and_render(&url(port, "/page-sri-bad"))
        .await
        .expect("slice renders /page-sri-bad")
        .png;
    assert!(
        !png_has_exact_red(&sri),
        "the slice refuses an image with mismatching integrity"
    );

    let alt = fetch_and_render(&url(port, "/page-alt"))
        .await
        .expect("slice renders /page-alt")
        .png;
    assert!(
        png_has_dark_ink(&alt),
        "the slice draws alt text for a missing image"
    );

    let redirected = fetch_and_render(&url(port, "/img-start"))
        .await
        .expect("slice renders /img-start")
        .png;
    assert!(
        png_has_exact_red(&redirected),
        "a relative <img> resolves against the final redirected URL"
    );
    assert!(
        !png_has_exact_blue(&redirected),
        "the redirected page does not fetch the image against the pre-redirect URL"
    );
}

/// Rendered-output evidence capture (as in `page_subresources`):
/// writes the `/page-png` frame as a PNG to
/// `$SPIRAL_SCREENSHOT_OUT` for attaching to the PR. Ignored
/// in normal runs; pixel assertions above are the proof.
#[test]
#[ignore = "evidence capture only; run explicitly with SPIRAL_SCREENSHOT_OUT set"]
fn capture_image_screenshot() {
    let (port, _) = start_server();
    let mut app = shell();
    open(&mut app, port, "/page-png");
    let out = std::env::var("SPIRAL_SCREENSHOT_OUT").expect("SPIRAL_SCREENSHOT_OUT set");
    let png = spiral_render::encode_png(app.frame()).expect("PNG encodes");
    std::fs::write(&out, png).expect("screenshot written");
    assert!(bbox_matching(&app, exact_red).is_some(), "the image drew");
}
