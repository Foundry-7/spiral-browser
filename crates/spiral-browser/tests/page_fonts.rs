//! Integration test: page text is shaped, measured and
//! drawn with bundled outline fonts (M3-57, ADR 0047).
//!
//! Drives the slice pipeline (`render_html_frame`: parse →
//! Gyre layout → paint → software rasteriser) with pages
//! whose text the old 5×7 bitmap font drew blank or
//! uniform: Latin-1/Greek/Cyrillic letters, bold, italic,
//! serif and monospace faces, and wrapping at shaped
//! advances. Pixel assertions are the proof; the ignored
//! capture test writes a PNG on request
//! (`SPIRAL_SCREENSHOT_OUT`), as in `window_links`.

use spiral_browser::render_html_frame;
use spiral_render::SoftwareRenderer;

fn render(html: &str) -> SoftwareRenderer {
    render_html_frame(html, "http://fonts.invalid/").expect("page renders")
}

fn page(body: &str) -> String {
    format!("<html><body style=\"margin: 0\">{body}</body></html>")
}

/// Ink = not the white page background and not transparent.
fn ink_pixels(frame: &SoftwareRenderer) -> Vec<(u32, u32)> {
    let mut ink = Vec::new();
    for y in 0..frame.height() {
        for x in 0..frame.width() {
            let p = frame.pixels()[(y * frame.width() + x) as usize];
            if p[3] > 0 && (p[0] < 200 || p[1] < 200 || p[2] < 200) {
                ink.push((x, y));
            }
        }
    }
    ink
}

fn ink_bbox(ink: &[(u32, u32)]) -> (u32, u32, u32, u32) {
    let min_x = ink.iter().map(|p| p.0).min().expect("ink present");
    let max_x = ink.iter().map(|p| p.0).max().expect("ink present");
    let min_y = ink.iter().map(|p| p.1).min().expect("ink present");
    let max_y = ink.iter().map(|p| p.1).max().expect("ink present");
    (min_x, min_y, max_x, max_y)
}

#[test]
fn non_ascii_text_draws_ink() {
    // The bitmap font drew every one of these blank.
    for text in ["é", "α", "ж", "ß"] {
        let frame = render(&page(&format!("<p style=\"font-size: 64px\">{text}</p>")));
        let ink = ink_pixels(&frame);
        assert!(
            ink.len() > 100,
            "{text:?} at 64px must draw substantial ink, got {} px",
            ink.len()
        );
    }
}

#[test]
fn bold_italic_serif_and_mono_faces_differ() {
    let word = "Hamburgefonstiv";
    let render_styled = |style: &str| {
        render(&page(&format!(
            "<p style=\"font-size: 40px; {style}\">{word}</p>"
        )))
    };
    let regular = render_styled("");
    let bold = render_styled("font-weight: bold");
    let italic = render_styled("font-style: italic");
    let serif = render_styled("font-family: serif");
    let mono = render_styled("font-family: monospace");

    let counts: Vec<usize> = [&regular, &bold, &italic, &serif, &mono]
        .iter()
        .map(|f| ink_pixels(f).len())
        .collect();
    for (name, count) in [
        ("regular", counts[0]),
        ("bold", counts[1]),
        ("italic", counts[2]),
        ("serif", counts[3]),
        ("mono", counts[4]),
    ] {
        assert!(count > 0, "{name} must draw ink");
    }
    // Bold strokes are heavier than regular strokes of the
    // same text at the same size.
    assert!(
        counts[1] > counts[0],
        "bold ink {} must exceed regular {}",
        counts[1],
        counts[0]
    );
    // Each face variant draws a different picture.
    let frames: Vec<Vec<[u8; 4]>> = [&bold, &italic, &serif, &mono]
        .iter()
        .map(|f| f.pixels().to_vec())
        .collect();
    let regular_pixels = regular.pixels();
    for (name, pixels) in [
        ("bold", &frames[0]),
        ("italic", &frames[1]),
        ("serif", &frames[2]),
        ("mono", &frames[3]),
    ] {
        assert_ne!(
            pixels.as_slice(),
            regular_pixels,
            "{name} frame must differ from regular"
        );
    }
    // Monospace advances are much wider than the narrow
    // glyphs of the same word in sans.
    let mono_box = ink_bbox(&ink_pixels(&mono));
    let sans_box = ink_bbox(&ink_pixels(&regular));
    assert!(
        mono_box.2 - mono_box.0 > sans_box.2 - sans_box.0,
        "mono width {} must exceed sans width {}",
        mono_box.2 - mono_box.0,
        sans_box.2 - sans_box.0
    );
    // Italic slant on a single H: the top of the ink
    // leans right of the bottom, unlike the upright face.
    let slant = |style: &str| -> f32 {
        let frame = render(&page(&format!(
            "<p style=\"font-size: 64px; {style}\">H</p>"
        )));
        let ink = ink_pixels(&frame);
        let (_, min_y, _, max_y) = ink_bbox(&ink);
        let centroid = |rows: std::ops::RangeInclusive<u32>| {
            let selected: Vec<u32> = ink
                .iter()
                .filter(|p| rows.contains(&p.1))
                .map(|p| p.0)
                .collect();
            selected.iter().sum::<u32>() as f32 / selected.len().max(1) as f32
        };
        let band = (max_y - min_y) / 4;
        centroid(min_y..=min_y + band) - centroid(max_y - band..=max_y)
    };
    assert!(
        slant("font-style: italic") > slant("") + 1.0,
        "italic H slant {} must exceed upright {}",
        slant("font-style: italic"),
        slant("")
    );
}

#[test]
fn ua_emphasis_and_code_faces_apply() {
    // Built-in UA rules (M3-57): <strong> is bold,
    // <em> is italic, <code> is monospace — no author
    // font styling involved.
    let plain = render(&page("<p style=\"font-size: 40px\">Strong</p>"));
    let strong = render(&page(
        "<p style=\"font-size: 40px\"><strong>Strong</strong></p>",
    ));
    assert!(
        ink_pixels(&strong).len() > ink_pixels(&plain).len(),
        "UA <strong> must be bold (ink {} vs {})",
        ink_pixels(&strong).len(),
        ink_pixels(&plain).len()
    );
    let code = render(&page(
        "<p style=\"font-size: 40px\"><code>iiiiiiii</code></p>",
    ));
    let sans = render(&page("<p style=\"font-size: 40px\">iiiiiiii</p>"));
    let code_box = ink_bbox(&ink_pixels(&code));
    let sans_box = ink_bbox(&ink_pixels(&sans));
    assert!(
        code_box.2 - code_box.0 > sans_box.2 - sans_box.0 + 10,
        "UA <code> monospace width {} must exceed sans {}",
        code_box.2 - code_box.0,
        sans_box.2 - sans_box.0
    );
}

#[test]
fn layout_wraps_at_shaped_advances() {
    // The div fits "aaaa bbbb" at real shaped advances;
    // a narrower one wraps "bbbb" to a second line (ink
    // reaches lower). This is layout measuring with the
    // drawn font through the page path.
    let font = spiral_gyre::TextFont::default();
    let two_words = spiral_gyre::fonts::shaped_width_px("aaaa bbbb", font, 16.0);
    let fits = render(&page(&format!(
        "<div style=\"width: {:.2}px\">aaaa bbbb</div>",
        two_words + 2.0
    )));
    let wraps = render(&page(&format!(
        "<div style=\"width: {:.2}px\">aaaa bbbb</div>",
        two_words - 8.0
    )));
    let fits_box = ink_bbox(&ink_pixels(&fits));
    let wraps_box = ink_bbox(&ink_pixels(&wraps));
    assert!(
        wraps_box.3 > fits_box.3 + 8,
        "wrapped second line must reach lower (fits bottom {}, wraps {})",
        fits_box.3,
        wraps_box.3
    );
}

#[test]
fn uncovered_script_text_draws_real_glyphs() {
    // M3-129 (ADR 0056): the bundled script fallback faces
    // draw real glyphs for scripts the original subset did
    // not cover, through the layout → paint → rasteriser
    // path. Two distinct same-length words per script must
    // not render as the same row of .notdef boxes.
    for (script, first, second) in [
        ("arabic", "كتاب", "سلام"),
        ("devanagari", "नदी", "कमल"),
        ("cjk", "你好世界", "日本語中"),
    ] {
        let render_word =
            |text: &str| render(&page(&format!("<p style=\"font-size: 64px\">{text}</p>")));
        let first_frame = render_word(first);
        let second_frame = render_word(second);
        let first_ink = ink_pixels(&first_frame);
        let second_ink = ink_pixels(&second_frame);
        assert!(
            first_ink.len() > 100,
            "{script} {first:?} must draw substantial ink, got {} px",
            first_ink.len()
        );
        assert!(
            second_ink.len() > 100,
            "{script} {second:?} must draw substantial ink, got {} px",
            second_ink.len()
        );
        assert_ne!(
            first_frame.pixels(),
            second_frame.pixels(),
            "{script} distinct words must draw distinct glyphs, not identical .notdef boxes"
        );
    }
}

/// Rendered-output evidence capture (as in `window_links`):
/// writes a fonts showcase page as a PNG to
/// `$SPIRAL_SCREENSHOT_OUT`.
#[test]
#[ignore = "evidence capture only; run explicitly with SPIRAL_SCREENSHOT_OUT set"]
fn capture_fonts_screenshot() {
    let out = std::env::var("SPIRAL_SCREENSHOT_OUT").expect("SPIRAL_SCREENSHOT_OUT set");
    let frame = render(&page(
        "<p style=\"font-size: 48px\">Café αλφα жизнь</p>\
         <p style=\"font-size: 48px; font-weight: bold\">Bold Hamburgefonstiv</p>\
         <p style=\"font-size: 48px; font-style: italic\">Italic Hamburgefonstiv</p>\
         <p style=\"font-size: 48px; font-family: serif\">Serif Hamburgefonstiv</p>\
         <p style=\"font-size: 48px; font-family: monospace\">Mono iiiiwwww</p>",
    ));
    let png = spiral_render::encode_png(&frame).expect("PNG encodes");
    std::fs::write(&out, png).expect("screenshot written");
    assert!(!ink_pixels(&frame).is_empty());
}

// ---------------------------------------------------------------------
// Downloaded web fonts through the real renderer (M3-69, ADR 0054):
// drives the shell (browser process + sandboxed renderer) against a
// loopback server, as `page_styles` does. The served font bytes are
// the bundled Noto Serif faces, so a page whose `@font-face` family
// wins must draw pixel-for-pixel the page that asks for `serif`
// directly, and a refused download must draw the bundled sans page.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::Arc;
use std::time::{Duration, Instant};

use spiral_browser::{fixture_by_name, ShellApp, WindowConfig};
use spiral_gyre::{GenericFamily, TextFont};

const SERIF_WOFF: &[u8] = include_bytes!("../../spiral-gyre/tests/fixtures/fonts/noto-serif.woff");
const SERIF_WOFF2: &[u8] =
    include_bytes!("../../spiral-gyre/tests/fixtures/fonts/noto-serif.woff2");
const SERIF_BOLD_WOFF2: &[u8] =
    include_bytes!("../../spiral-gyre/tests/fixtures/fonts/noto-serif-bold.woff2");
const DEVANAGARI_BOLD_TTF: &[u8] =
    include_bytes!("../../spiral-gyre/tests/fixtures/fonts/noto-devanagari-bold.ttf");
const TWEMOJI_COLR_TTF: &[u8] =
    include_bytes!("../../spiral-gyre/tests/fixtures/fonts/twemoji-colr.ttf");

fn bundled(family: GenericFamily, bold: bool) -> Vec<u8> {
    TextFont {
        family,
        bold,
        ..TextFont::default()
    }
    .face_bytes()
    .to_vec()
}

fn font_page(head: &str, paragraph_style: &str, text: &str) -> Vec<u8> {
    format!(
        "<html><head><title>Fonts</title>{head}</head>\
         <body style=\"margin: 0\"><p style=\"{paragraph_style}\">{text}</p></body></html>"
    )
    .into_bytes()
}

fn font_face_rule(src: &str, extra: &str) -> String {
    format!("@font-face {{ font-family: 'Probe Face'; src: {src}; {extra} }}")
}

/// Test-only standard base64 encoder for the inline
/// `data:` fixture page (RFC 4648 alphabet with padding).
fn base64_encode(data: &[u8]) -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in data.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        out.push(ALPHABET[(b[0] >> 2) as usize] as char);
        out.push(ALPHABET[(((b[0] & 0x3) << 4) | (b[1] >> 4)) as usize] as char);
        out.push(if chunk.len() > 1 {
            ALPHABET[(((b[1] & 0xF) << 2) | (b[2] >> 6)) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            ALPHABET[(b[2] & 0x3F) as usize] as char
        } else {
            '='
        });
    }
    out
}

struct FontServer {
    port: u16,
}

fn start_font_server() -> FontServer {
    let serif = Arc::new(bundled(GenericFamily::Serif, false));
    let serif_bold = Arc::new(bundled(GenericFamily::Serif, true));
    let serif_encoded = Arc::new(base64_encode(&serif));
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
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
            let (status, headers, body) = font_respond(
                &path,
                &serif,
                &serif_bold,
                &serif_encoded,
                SERIF_WOFF,
                SERIF_WOFF2,
                SERIF_BOLD_WOFF2,
            );
            let head = format!(
                "HTTP/1.1 {status}\r\n{headers}content-length: {}\r\nconnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(&body);
            let _ = stream.flush();
        }
    });
    FontServer { port }
}

fn font_respond(
    path: &str,
    serif: &[u8],
    serif_bold: &[u8],
    serif_encoded: &str,
    serif_woff: &[u8],
    serif_woff2: &[u8],
    serif_bold_woff2: &[u8],
) -> (&'static str, String, Vec<u8>) {
    let ok = "200 OK";
    let html = "content-type: text/html\r\n";
    let text = "Hamburgefonstiv É";
    let probe = "font-family: 'Probe Face', sans-serif; font-size: 40px";
    // The shared-budget page (M3-69 review fix): 33 linked
    // sheets (the loader allows 32 fetches per page), then
    // an inline `@font-face`. With one whole-page budget
    // the font fetch refuses and the page draws sans; with
    // a second font budget it would draw serif.
    if let Some(stripped) = path.strip_prefix("/many-sheets-") {
        let n: u32 = stripped.parse().unwrap_or(0);
        return if n == 0 {
            let links: String = (1..=33)
                .map(|i| format!("<link rel=\"stylesheet\" href=\"/sheet-{i}.css\">"))
                .collect();
            (
                ok,
                html.to_string(),
                font_page(
                    &format!(
                        "{links}<style>{}</style>",
                        font_face_rule("url(/serif.ttf) format('truetype')", "")
                    ),
                    probe,
                    text,
                ),
            )
        } else {
            // Each sheet is inert (a harmless comment rule);
            // only the fetch counts matter.
            (
                ok,
                "content-type: text/css\r\n".to_string(),
                format!("/* sheet {n} */\np {{ }}").into_bytes(),
            )
        };
    }
    match path {
        "/serif.ttf" | "/css/serif.ttf" => {
            (ok, "content-type: font/ttf\r\n".to_string(), serif.to_vec())
        }
        "/serif-bold.ttf" => (
            ok,
            "content-type: font/ttf\r\n".to_string(),
            serif_bold.to_vec(),
        ),
        "/serif.woff" => (
            ok,
            "content-type: font/woff\r\n".to_string(),
            serif_woff.to_vec(),
        ),
        "/serif.woff2" => (
            ok,
            "content-type: font/woff2\r\n".to_string(),
            serif_woff2.to_vec(),
        ),
        "/serif-bold.woff2" => (
            ok,
            "content-type: font/woff2\r\n".to_string(),
            serif_bold_woff2.to_vec(),
        ),
        "/serif-broken.woff2" => (
            ok,
            "content-type: font/woff2\r\n".to_string(),
            serif_woff2[..serif_woff2.len() / 2].to_vec(),
        ),
        "/css/fonts.css" => (
            ok,
            "content-type: text/css\r\n".to_string(),
            font_face_rule("url(serif.ttf) format('truetype')", "").into_bytes(),
        ),
        "/webfont" => (
            ok,
            html.to_string(),
            font_page(
                &format!(
                    "<style>{}</style>",
                    font_face_rule("url(/serif.ttf) format('truetype')", "")
                ),
                probe,
                text,
            ),
        ),
        "/webfont-linked" => (
            ok,
            html.to_string(),
            font_page(
                "<link rel=\"stylesheet\" href=\"/css/fonts.css\">",
                probe,
                text,
            ),
        ),
        "/webfont-data" => (
            ok,
            html.to_string(),
            font_page(
                &format!(
                    "<style>{}</style>",
                    font_face_rule(
                        &format!("url(data:font/ttf;base64,{serif_encoded}) format('truetype')"),
                        ""
                    )
                ),
                probe,
                text,
            ),
        ),
        "/webfont-data-csp" => (
            ok,
            "content-type: text/html\r\ncontent-security-policy: font-src 'none'\r\n".to_string(),
            font_page(
                &format!(
                    "<style>{}</style>",
                    font_face_rule(
                        &format!("url(data:font/ttf;base64,{serif_encoded}) format('truetype')"),
                        ""
                    )
                ),
                probe,
                text,
            ),
        ),
        "/webfont-woff" => (
            ok,
            html.to_string(),
            font_page(
                &format!("<style>{}</style>", font_face_rule("url(/serif.woff)", "")),
                probe,
                text,
            ),
        ),
        "/webfont-woff2" => (
            ok,
            html.to_string(),
            font_page(
                &format!("<style>{}</style>", font_face_rule("url(/serif.woff2)", "")),
                probe,
                text,
            ),
        ),
        "/webfont-woff-format" => (
            ok,
            html.to_string(),
            font_page(
                &format!(
                    "<style>{}</style>",
                    font_face_rule("url(/serif.woff) format('woff')", "")
                ),
                probe,
                text,
            ),
        ),
        "/webfont-woff2-format" => (
            ok,
            html.to_string(),
            font_page(
                &format!(
                    "<style>{}</style>",
                    font_face_rule("url(/serif.woff2) format('woff2')", "")
                ),
                probe,
                text,
            ),
        ),
        "/webfont-woff2-bold" => (
            ok,
            html.to_string(),
            font_page(
                &format!(
                    "<style>{}</style>",
                    font_face_rule("url(/serif-bold.woff2)", "font-weight: 700;")
                ),
                "font-family: 'Probe Face', sans-serif; font-weight: bold; font-size: 40px",
                text,
            ),
        ),
        "/webfont-woff2-broken" => (
            ok,
            html.to_string(),
            font_page(
                &format!(
                    "<style>{}</style>",
                    font_face_rule("url(/serif-broken.woff2)", "")
                ),
                probe,
                text,
            ),
        ),
        "/webfont-bold" => (
            ok,
            html.to_string(),
            font_page(
                &format!(
                    "<style>{}</style>",
                    font_face_rule(
                        "url(/serif-bold.ttf) format('truetype')",
                        "font-weight: 700;"
                    )
                ),
                "font-family: 'Probe Face', sans-serif; font-weight: bold; font-size: 40px",
                text,
            ),
        ),
        "/webfont-csp" => (
            ok,
            "content-type: text/html\r\ncontent-security-policy: font-src 'none'\r\n".to_string(),
            font_page(
                &format!(
                    "<style>{}</style>",
                    font_face_rule("url(/serif.ttf) format('truetype')", "")
                ),
                probe,
                text,
            ),
        ),
        "/webfont-missing" => (
            ok,
            html.to_string(),
            font_page(
                &format!(
                    "<style>{}</style>",
                    font_face_rule("url(/nope.ttf) format('truetype')", "")
                ),
                probe,
                text,
            ),
        ),
        "/webfont-local" => (
            ok,
            html.to_string(),
            font_page(
                &format!(
                    "<style>{}</style>",
                    font_face_rule("local('Probe Face')", "")
                ),
                probe,
                text,
            ),
        ),
        "/webfont-ranged" => (
            ok,
            html.to_string(),
            font_page(
                &format!(
                    "<style>{}</style>",
                    font_face_rule(
                        "url(/serif.ttf) format('truetype')",
                        "unicode-range: U+0400-04FF;"
                    )
                ),
                probe,
                text,
            ),
        ),
        "/serif" => (
            ok,
            html.to_string(),
            font_page("", "font-family: serif; font-size: 40px", text),
        ),
        "/devanagari" => (
            ok,
            html.to_string(),
            font_page("", "font-size: 40px", "नमस्ते"),
        ),
        "/devanagari-webfont" => (
            ok,
            html.to_string(),
            font_page(
                &format!(
                    "<style>{}</style>",
                    font_face_rule("url(/devanagari-bold.ttf) format('truetype')", "")
                ),
                "font-family: 'Probe Face', sans-serif; font-size: 40px",
                "नमस्ते",
            ),
        ),
        "/devanagari-bold.ttf" => (
            ok,
            "content-type: font/ttf\r\n".to_string(),
            DEVANAGARI_BOLD_TTF.to_vec(),
        ),
        "/twemoji.ttf" => (
            ok,
            "content-type: font/ttf\r\n".to_string(),
            TWEMOJI_COLR_TTF.to_vec(),
        ),
        "/emoji" => (
            ok,
            html.to_string(),
            font_page(
                &format!("<style>{}</style>", font_face_rule("url(/twemoji.ttf)", "")),
                "font-family: 'Probe Face', sans-serif; font-size: 64px",
                "😀",
            ),
        ),
        "/emoji-twice" => (
            ok,
            html.to_string(),
            font_page(
                &format!("<style>{}</style>", font_face_rule("url(/twemoji.ttf)", "")),
                "font-family: 'Probe Face', sans-serif; font-size: 64px",
                "😀😀",
            ),
        ),
        "/emoji-sans" => (ok, html.to_string(), font_page("", "font-size: 64px", "😀")),
        "/cjk" => (
            ok,
            html.to_string(),
            font_page("", "font-size: 40px", "你好世界"),
        ),
        "/arabic" => (
            ok,
            html.to_string(),
            font_page("", "font-size: 40px", "مرحبا"),
        ),
        "/serif-bold" => (
            ok,
            html.to_string(),
            font_page(
                "",
                "font-family: serif; font-weight: bold; font-size: 40px",
                text,
            ),
        ),
        "/sans" => (ok, html.to_string(), font_page("", "font-size: 40px", text)),
        _ => ("404 Not Found", String::new(), Vec::new()),
    }
}

fn font_shell() -> ShellApp {
    ShellApp::new(
        WindowConfig {
            ephemeral: true,
            ..WindowConfig::default()
        },
        fixture_by_name("alpha").expect("alpha fixture"),
    )
    .expect("shell app")
}

fn open_font_page(app: &mut ShellApp, port: u16, path: &str) -> Vec<(u32, u32)> {
    app.navigate_to(&format!("http://127.0.0.1:{port}{path}"))
        .expect("navigate");
    let deadline = Instant::now() + Duration::from_secs(30);
    while app.navigation_in_flight() {
        let _ = app.poll_renderer();
        assert!(
            Instant::now() < deadline,
            "navigation to {path} did not settle"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(app.navigation_error(), None, "{path}");
    let ink = ink_pixels(app.frame());
    assert!(!ink.is_empty(), "{path} must draw ink");
    ink
}

#[test]
fn downloaded_web_fonts_join_selection_and_refusals_fall_back() {
    let server = start_font_server();
    let mut app = font_shell();
    let port = server.port;

    let serif = open_font_page(&mut app, port, "/serif");
    let sans = open_font_page(&mut app, port, "/sans");
    let serif_bold = open_font_page(&mut app, port, "/serif-bold");
    assert_ne!(serif, sans, "serif and sans pages differ (harness sanity)");

    // Inline `@font-face`: the downloaded serif bytes are
    // the face the probe family resolves to, for both
    // measurement and drawing.
    assert_eq!(
        open_font_page(&mut app, port, "/webfont"),
        serif,
        "downloaded @font-face draws exactly the serif face"
    );
    // A linked stylesheet's `@font-face`, its relative
    // `src` resolved against the stylesheet URL.
    assert_eq!(
        open_font_page(&mut app, port, "/webfont-linked"),
        serif,
        "linked-stylesheet @font-face draws the serif face"
    );
    // Weight joins selection: a bold request picks the
    // family's bold face.
    assert_eq!(
        open_font_page(&mut app, port, "/webfont-bold"),
        serif_bold,
        "bold web font draws exactly the bold serif face"
    );

    // WOFF 1.0 and WOFF 2.0 candidates decode to the same
    // sfnt face (M3-128): regular and bold draw pixel-for-
    // pixel the direct-serif pages, and a truncated WOFF2
    // payload is refused with the bundled fallback.
    assert_eq!(
        open_font_page(&mut app, port, "/webfont-woff"),
        serif,
        "WOFF 1.0 @font-face draws exactly the serif face"
    );
    assert_eq!(
        open_font_page(&mut app, port, "/webfont-woff2"),
        serif,
        "WOFF 2.0 @font-face draws exactly the serif face"
    );
    // The canonical `format('woff')`/`format('woff2')`
    // hints must reach the decoder rather than skipping the
    // candidate (M3-128 review fix).
    assert_eq!(
        open_font_page(&mut app, port, "/webfont-woff-format"),
        serif,
        "format('woff') candidate decodes and draws the serif face"
    );
    assert_eq!(
        open_font_page(&mut app, port, "/webfont-woff2-format"),
        serif,
        "format('woff2') candidate decodes and draws the serif face"
    );
    assert_eq!(
        open_font_page(&mut app, port, "/webfont-woff2-bold"),
        serif_bold,
        "bold WOFF 2.0 @font-face joins weight selection"
    );
    assert_eq!(
        open_font_page(&mut app, port, "/webfont-woff2-broken"),
        sans,
        "a truncated WOFF 2.0 payload falls back to the bundle"
    );

    // CSP `font-src 'none'` refuses the fetch per hop in
    // the client: the bundled sans fallback draws.
    assert_eq!(
        open_font_page(&mut app, port, "/webfont-csp"),
        sans,
        "CSP font-src refusal falls back to the bundle"
    );
    // An inline `data:` font decodes under the same
    // budget and draws the downloaded face; the same CSP
    // refusal applies to it.
    assert_eq!(
        open_font_page(&mut app, port, "/webfont-data"),
        serif,
        "inline data: web font draws exactly the serif face"
    );
    assert_eq!(
        open_font_page(&mut app, port, "/webfont-data-csp"),
        sans,
        "CSP font-src refusal applies to data: fonts too"
    );
    // A 404 font is skipped the same way.
    assert_eq!(
        open_font_page(&mut app, port, "/webfont-missing"),
        sans,
        "missing font falls back to the bundle"
    );
    // `local(...)` is never honoured: a page supplies font
    // bytes only through the loader, never by naming a
    // local file.
    assert_eq!(
        open_font_page(&mut app, port, "/webfont-local"),
        sans,
        "local() candidates are never honoured"
    );
    // `unicode-range` gates the face: Latin text is
    // outside the Cyrillic-only range, so it draws the
    // bundled fallback, not the downloaded face.
    assert_eq!(
        open_font_page(&mut app, port, "/webfont-ranged"),
        sans,
        "unicode-range excludes gated-out Latin text"
    );
    // The bundled script fallback faces draw real glyphs
    // through the confined renderer too (M3-129, ADR 0056);
    // a covering @font-face for Devanagari still wins: the
    // probe page draws the downloaded bold face instead of
    // the bundled regular fallback.
    let devanagari = open_font_page(&mut app, port, "/devanagari");
    let devanagari_web = open_font_page(&mut app, port, "/devanagari-webfont");
    assert_ne!(
        devanagari_web, devanagari,
        "covering @font-face must draw the downloaded Devanagari face, not the bundled fallback"
    );
    let cjk = open_font_page(&mut app, port, "/cjk");
    let arabic = open_font_page(&mut app, port, "/arabic");
    assert!(cjk.len() > 100, "CJK fallback text must draw ink");
    assert!(arabic.len() > 100, "Arabic fallback text must draw ink");
    // One whole-page budget (M3-69 review fix): 33 linked
    // sheets spend the loader's 32 fetches before the
    // inline `@font-face` is tried, so the font fetch
    // refuses and the page draws sans — never a second
    // font budget on top of the loader's.
    assert_eq!(
        open_font_page(&mut app, port, "/many-sheets-0"),
        sans,
        "fonts spend the loader's one page budget, not a second one"
    );
}

#[test]
fn colour_emoji_webfont_draws_colour_pixels() {
    // M3-130 (ADR 0058): a page loading a committed COLRv0/CPAL
    // emoji face through `@font-face` draws palette-coloured
    // pixels through the confined renderer, at the chosen
    // face's own em advance (512/512 units per em at 64px),
    // while the bundled fallback stays monochrome `.notdef`.
    let server = start_font_server();
    let mut app = font_shell();
    let port = server.port;
    let single_ink = open_font_page(&mut app, port, "/emoji");
    let coloured = app
        .frame()
        .pixels()
        .iter()
        .filter(|p| p[3] > 0 && p[0].abs_diff(p[2]) > 40)
        .count();
    let yellow = app
        .frame()
        .pixels()
        .iter()
        .filter(|p| p[3] > 0 && p[0] > 200 && p[1] > 150 && p[2] < 120)
        .count();
    assert!(
        coloured > 100 && yellow > 100,
        "COLRv0 emoji must draw palette colour ink (chromatic {coloured}, yellow {yellow})"
    );
    let single_box = ink_bbox(&single_ink);
    let single_width = single_box.2 - single_box.0;
    let two_ink = open_font_page(&mut app, port, "/emoji-twice");
    let two_box = ink_bbox(&two_ink);
    assert!(
        two_box.2 - two_box.0 > single_width + 40,
        "second emoji advances by the face's em: single {single_width}, two {}",
        two_box.2 - two_box.0
    );
    // Without the page-supplied face, the bundle has no emoji
    // glyph: no palette colour appears.
    let fallback_ink = open_font_page(&mut app, port, "/emoji-sans");
    assert!(
        !fallback_ink.is_empty(),
        "fallback .notdef must still draw ink"
    );
    let fallback_colour = app
        .frame()
        .pixels()
        .iter()
        .filter(|p| p[3] > 0 && p[0].abs_diff(p[2]) > 40)
        .count();
    assert_eq!(
        fallback_colour, 0,
        "bundled fallback must stay monochrome for uncovered emoji"
    );
}
