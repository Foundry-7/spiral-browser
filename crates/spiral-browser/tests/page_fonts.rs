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
