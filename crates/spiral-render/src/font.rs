//! Built-in 5x7 bitmap font for software rendering.
//!
//! Supports ASCII 0x20 (space) through 0x7E (`~`) — 95 glyphs. Each glyph is
//! stored as 5 columns from the left, each 7 bits with the least
//! significant bit at the top.
//!
//! Page text is drawn from bundled outline fonts instead
//! (M3-57, ADR 0047): Gyre shapes runs over its embedded
//! Noto faces and this module rasterises the shaped
//! glyph outlines ([`rasterize_outline`]). This bitmap
//! font remains only for browser chrome drawn outside the
//! display list (the permission prompt): [`glyph_for_char`]
//! maps any non-ASCII character to the space glyph so
//! callers never need byte-level surgery, and wide (CJK)
//! characters are blank too, as before.

/// Width of every glyph bitmap in pixels.
pub const GLYPH_WIDTH: u32 = 5;
/// Height of every glyph bitmap in pixels.
pub const GLYPH_HEIGHT: u32 = 7;
/// One glyph: its columns from the left, the least significant bit of
/// each at the top.
pub type Glyph = [u8; GLYPH_WIDTH as usize];
/// Horizontal advance per glyph in pixels (includes 1px gap).
pub const GLYPH_ADVANCE: u32 = 6;

/// Look up a glyph bitmap by ASCII byte. Returns `None` for unsupported chars
/// (callers can substitute a space).
#[must_use]
pub fn glyph(c: u8) -> Option<Glyph> {
    let idx = match c {
        0x20..=0x7E => (c - 0x20) as usize,
        _ => return None,
    };
    FONT.get(idx).copied()
}

/// Fallback for unsupported characters.
#[must_use]
pub fn space_glyph() -> Glyph {
    [0; GLYPH_WIDTH as usize]
}

/// Glyph bitmap for a `char`: the ASCII glyph when covered,
/// otherwise the space glyph (script-aware coverage and wide
/// advances are the shaped-text path's concern — see the module
/// docs). Total function: never panics.
#[must_use]
pub fn glyph_for_char(ch: char) -> Glyph {
    match u8::try_from(ch as u32) {
        Ok(byte) => glyph(byte).unwrap_or_else(space_glyph),
        Err(_) => space_glyph(),
    }
}

/// Measure the pixel width of `text` at the default advance.
#[must_use]
pub fn text_width(text: &str) -> u32 {
    if text.is_empty() {
        return 0;
    }
    let chars = text.chars().count() as u32;
    // advance * n - trailing gap
    (chars * GLYPH_ADVANCE).saturating_sub(1)
}

// ---------------------------------------------------------------------------
// Font data
// ---------------------------------------------------------------------------

#[allow(clippy::unreadable_literal)]
const FONT: [Glyph; 95] = [
    [0x00, 0x00, 0x00, 0x00, 0x00], // space
    [0x00, 0x00, 0x5F, 0x00, 0x00], // !
    [0x00, 0x07, 0x00, 0x07, 0x00], // "
    [0x14, 0x7F, 0x14, 0x7F, 0x14], // #
    [0x24, 0x2A, 0x7F, 0x2A, 0x12], // $
    [0x23, 0x13, 0x08, 0x64, 0x62], // %
    [0x36, 0x49, 0x55, 0x22, 0x50], // &
    [0x00, 0x05, 0x03, 0x00, 0x00], // '
    [0x00, 0x1C, 0x22, 0x41, 0x00], // (
    [0x00, 0x41, 0x22, 0x1C, 0x00], // )
    [0x08, 0x2A, 0x1C, 0x2A, 0x08], // *
    [0x08, 0x08, 0x3E, 0x08, 0x08], // +
    [0x00, 0x50, 0x30, 0x00, 0x00], // ,
    [0x08, 0x08, 0x08, 0x08, 0x08], // -
    [0x00, 0x60, 0x60, 0x00, 0x00], // .
    [0x20, 0x10, 0x08, 0x04, 0x02], // /
    [0x3E, 0x51, 0x49, 0x45, 0x3E], // 0
    [0x00, 0x42, 0x7F, 0x40, 0x00], // 1
    [0x42, 0x61, 0x51, 0x49, 0x46], // 2
    [0x21, 0x41, 0x45, 0x4B, 0x31], // 3
    [0x18, 0x14, 0x12, 0x7F, 0x10], // 4
    [0x27, 0x45, 0x45, 0x45, 0x39], // 5
    [0x3C, 0x4A, 0x49, 0x49, 0x30], // 6
    [0x01, 0x71, 0x09, 0x05, 0x03], // 7
    [0x36, 0x49, 0x49, 0x49, 0x36], // 8
    [0x06, 0x49, 0x49, 0x29, 0x1E], // 9
    [0x00, 0x36, 0x36, 0x00, 0x00], // :
    [0x00, 0x56, 0x36, 0x00, 0x00], // ;
    [0x00, 0x08, 0x14, 0x22, 0x41], // <
    [0x14, 0x14, 0x14, 0x14, 0x14], // =
    [0x00, 0x41, 0x22, 0x14, 0x08], // >
    [0x02, 0x01, 0x51, 0x09, 0x06], // ?
    [0x32, 0x49, 0x79, 0x41, 0x3E], // @
    [0x7E, 0x11, 0x11, 0x11, 0x7E], // A
    [0x7F, 0x49, 0x49, 0x49, 0x36], // B
    [0x3E, 0x41, 0x41, 0x41, 0x22], // C
    [0x7F, 0x41, 0x41, 0x22, 0x1C], // D
    [0x7F, 0x49, 0x49, 0x49, 0x41], // E
    [0x7F, 0x09, 0x09, 0x01, 0x01], // F
    [0x3E, 0x41, 0x41, 0x51, 0x32], // G
    [0x7F, 0x08, 0x08, 0x08, 0x7F], // H
    [0x00, 0x41, 0x7F, 0x41, 0x00], // I
    [0x20, 0x40, 0x41, 0x3F, 0x01], // J
    [0x7F, 0x08, 0x14, 0x22, 0x41], // K
    [0x7F, 0x40, 0x40, 0x40, 0x40], // L
    [0x7F, 0x02, 0x04, 0x02, 0x7F], // M
    [0x7F, 0x04, 0x08, 0x10, 0x7F], // N
    [0x3E, 0x41, 0x41, 0x41, 0x3E], // O
    [0x7F, 0x09, 0x09, 0x09, 0x06], // P
    [0x3E, 0x41, 0x51, 0x21, 0x5E], // Q
    [0x7F, 0x09, 0x19, 0x29, 0x46], // R
    [0x46, 0x49, 0x49, 0x49, 0x31], // S
    [0x01, 0x01, 0x7F, 0x01, 0x01], // T
    [0x3F, 0x40, 0x40, 0x40, 0x3F], // U
    [0x1F, 0x20, 0x40, 0x20, 0x1F], // V
    [0x3F, 0x40, 0x38, 0x40, 0x3F], // W
    [0x63, 0x14, 0x08, 0x14, 0x63], // X
    [0x03, 0x04, 0x78, 0x04, 0x03], // Y
    [0x61, 0x51, 0x49, 0x45, 0x43], // Z
    [0x00, 0x00, 0x7F, 0x41, 0x41], // [
    [0x02, 0x04, 0x08, 0x10, 0x20], // backslash
    [0x00, 0x41, 0x41, 0x7F, 0x00], // ]
    [0x04, 0x02, 0x01, 0x02, 0x04], // ^
    [0x40, 0x40, 0x40, 0x40, 0x40], // _
    [0x00, 0x01, 0x02, 0x04, 0x00], // `
    [0x20, 0x54, 0x54, 0x54, 0x78], // a
    [0x7F, 0x48, 0x44, 0x44, 0x38], // b
    [0x38, 0x44, 0x44, 0x44, 0x20], // c
    [0x38, 0x44, 0x44, 0x48, 0x7F], // d
    [0x38, 0x54, 0x54, 0x54, 0x18], // e
    [0x08, 0x7E, 0x09, 0x01, 0x02], // f
    [0x08, 0x14, 0x54, 0x54, 0x3C], // g
    [0x7F, 0x08, 0x04, 0x04, 0x78], // h
    [0x00, 0x44, 0x7D, 0x40, 0x00], // i
    [0x20, 0x40, 0x44, 0x3D, 0x00], // j
    [0x00, 0x7F, 0x10, 0x28, 0x44], // k
    [0x00, 0x41, 0x7F, 0x40, 0x00], // l
    [0x7C, 0x04, 0x18, 0x04, 0x78], // m
    [0x7C, 0x08, 0x04, 0x04, 0x78], // n
    [0x38, 0x44, 0x44, 0x44, 0x38], // o
    [0x7C, 0x14, 0x14, 0x14, 0x08], // p
    [0x08, 0x14, 0x14, 0x18, 0x7C], // q
    [0x7C, 0x08, 0x04, 0x04, 0x08], // r
    [0x48, 0x54, 0x54, 0x54, 0x20], // s
    [0x04, 0x3F, 0x44, 0x40, 0x20], // t
    [0x3C, 0x40, 0x40, 0x20, 0x7C], // u
    [0x1C, 0x20, 0x40, 0x20, 0x1C], // v
    [0x3C, 0x40, 0x30, 0x40, 0x3C], // w
    [0x44, 0x28, 0x10, 0x28, 0x44], // x
    [0x0C, 0x50, 0x50, 0x50, 0x3C], // y
    [0x44, 0x64, 0x54, 0x4C, 0x44], // z
    [0x00, 0x08, 0x36, 0x41, 0x00], // {
    [0x00, 0x00, 0x7F, 0x00, 0x00], // |
    [0x00, 0x41, 0x36, 0x08, 0x00], // }
    [0x08, 0x04, 0x08, 0x10, 0x08], // ~
];

// ---------------------------------------------------------------------------
// Outline glyph rasterisation (M3-57)
// ---------------------------------------------------------------------------

/// A rasterised outline glyph: per-pixel coverage
/// (0–255, row-major from the top) plus its bearing
/// relative to the pen position and baseline, in pixels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutlineGlyphBitmap {
    /// Mask width in pixels.
    pub width: u32,
    /// Mask height in pixels.
    pub height: u32,
    /// X offset from the pen position to the mask's left
    /// edge (may be negative).
    pub left: i32,
    /// Distance from the baseline up to the mask's top.
    pub top: i32,
    /// Coverage per pixel, row-major, length `width * height`.
    /// Shared so the renderer's glyph cache can hand a
    /// bitmap to the blit without copying it.
    pub coverage: std::sync::Arc<[u8]>,
}

/// Collects a glyph outline as flattened contours in
/// scaled pixel space (origin at the baseline, y up, as
/// skrifa emits).
#[derive(Default)]
struct CollectPen {
    contours: Vec<Vec<(f32, f32)>>,
    current: Vec<(f32, f32)>,
}

impl CollectPen {
    fn finish(&mut self) {
        if !self.current.is_empty() {
            self.contours.push(std::mem::take(&mut self.current));
        }
    }

    fn last(&self) -> (f32, f32) {
        self.current.last().copied().unwrap_or((0.0, 0.0))
    }
}

fn steps_for(length: f32) -> usize {
    let steps = (length / 3.0).ceil() as i64;
    steps.clamp(2, 32) as usize
}

impl skrifa::outline::OutlinePen for CollectPen {
    fn move_to(&mut self, x: f32, y: f32) {
        self.finish();
        self.current.push((x, y));
    }

    fn line_to(&mut self, x: f32, y: f32) {
        self.current.push((x, y));
    }

    fn quad_to(&mut self, cx: f32, cy: f32, x: f32, y: f32) {
        let (x0, y0) = self.last();
        let length = ((cx - x0).powi(2) + (cy - y0).powi(2)).sqrt()
            + ((x - cx).powi(2) + (y - cy).powi(2)).sqrt();
        let steps = steps_for(length);
        for i in 1..=steps {
            let t = i as f32 / steps as f32;
            let mt = 1.0 - t;
            let px = mt * mt * x0 + 2.0 * mt * t * cx + t * t * x;
            let py = mt * mt * y0 + 2.0 * mt * t * cy + t * t * y;
            self.current.push((px, py));
        }
    }

    fn curve_to(&mut self, cx0: f32, cy0: f32, cx1: f32, cy1: f32, x: f32, y: f32) {
        let (x0, y0) = self.last();
        let length = ((cx0 - x0).powi(2) + (cy0 - y0).powi(2)).sqrt()
            + ((cx1 - cx0).powi(2) + (cy1 - cy0).powi(2)).sqrt()
            + ((x - cx1).powi(2) + (y - cy1).powi(2)).sqrt();
        let steps = steps_for(length);
        for i in 1..=steps {
            let t = i as f32 / steps as f32;
            let mt = 1.0 - t;
            let px = mt * mt * mt * x0
                + 3.0 * mt * mt * t * cx0
                + 3.0 * mt * t * t * cx1
                + t * t * t * x;
            let py = mt * mt * mt * y0
                + 3.0 * mt * mt * t * cy0
                + 3.0 * mt * t * t * cy1
                + t * t * t * y;
            self.current.push((px, py));
        }
    }

    fn close(&mut self) {
        self.finish();
    }
}

/// Raster sizes are computed at most at this em size;
/// larger requests upscale the capped raster with a
/// bounded output (M3-57 review round 1: `font-size` is
/// page-controlled, so raster cost and mask size must
/// not grow without bound).
pub const MAX_RASTER_PX: f32 = 512.0;
/// Upper bound on pixels in one glyph mask.
pub const MAX_MASK_PIXELS: usize = 4_194_304;

/// Rasterise one outline glyph from font `bytes` at
/// `px_size` (the em size in pixels), unhinted, with 4×
/// vertical supersampling and exact horizontal coverage.
/// Requests above [`MAX_RASTER_PX`] rasterise at the cap
/// and nearest-neighbour upscale within
/// [`MAX_MASK_PIXELS`], so huge page-controlled sizes
/// stay quick and bounded (the glyph draws visibly,
/// coarsely, never silently blank). Returns `None` when
/// the font or glyph cannot be read; a glyph with no
/// outline (space) yields an empty bitmap.
#[must_use]
pub fn rasterize_outline(bytes: &[u8], glyph_id: u32, px_size: f32) -> Option<OutlineGlyphBitmap> {
    if !px_size.is_finite() || px_size <= 0.0 {
        return None;
    }
    if px_size <= MAX_RASTER_PX {
        return rasterize_at_size(bytes, glyph_id, px_size);
    }
    let base = rasterize_at_size(bytes, glyph_id, MAX_RASTER_PX)?;
    if base.width == 0 || base.height == 0 {
        return Some(base);
    }
    // Largest allowed scale (monotonic in px_size, unlike
    // repeated halving): fit both the pixel cap and the
    // 4096px side cap.
    let mut scale = px_size / MAX_RASTER_PX;
    if base.width > 0 && base.height > 0 {
        let by_pixels = (MAX_MASK_PIXELS as f32 / (base.width as f32 * base.height as f32)).sqrt();
        let by_side = 4096.0 / base.width.max(base.height) as f32;
        scale = scale.min(by_pixels).min(by_side);
    }
    // Ceil rounding can push the product a hair past the
    // pixel cap; shrink until both caps hold exactly.
    let mut out_w = ((base.width as f32) * scale).ceil() as u32;
    let mut out_h = ((base.height as f32) * scale).ceil() as u32;
    while (out_w as usize) * (out_h as usize) > MAX_MASK_PIXELS || out_w > 4096 || out_h > 4096 {
        scale *= 0.95;
        out_w = ((base.width as f32) * scale).ceil() as u32;
        out_h = ((base.height as f32) * scale).ceil() as u32;
    }
    let mut coverage = vec![0u8; (out_w as usize) * (out_h as usize)];
    for row in 0..out_h {
        let src_row = ((row as f32 / scale) as usize).min((base.height - 1) as usize);
        for col in 0..out_w {
            let src_col = ((col as f32 / scale) as usize).min((base.width - 1) as usize);
            coverage[(row as usize) * (out_w as usize) + col as usize] =
                base.coverage[src_row * (base.width as usize) + src_col];
        }
    }
    Some(OutlineGlyphBitmap {
        width: out_w,
        height: out_h,
        left: (base.left as f32 * scale).round() as i32,
        top: (base.top as f32 * scale).round() as i32,
        coverage: std::sync::Arc::from(coverage),
    })
}

fn rasterize_at_size(bytes: &[u8], glyph_id: u32, px_size: f32) -> Option<OutlineGlyphBitmap> {
    use skrifa::outline::DrawSettings;
    use skrifa::{FontRef, GlyphId, MetadataProvider};

    if !px_size.is_finite() || px_size <= 0.0 {
        return None;
    }
    let font = FontRef::new(bytes).ok()?;
    let glyph = font.outline_glyphs().get(GlyphId::new(glyph_id))?;
    let settings = DrawSettings::unhinted(
        skrifa::instance::Size::new(px_size),
        skrifa::instance::LocationRef::default(),
    );
    let mut pen = CollectPen::default();
    glyph.draw(settings, &mut pen).ok()?;
    pen.finish();

    // Flatten contours to closed segments (y up).
    let mut segments: Vec<(f32, f32, f32, f32)> = Vec::new();
    let (mut min_x, mut min_y) = (f32::INFINITY, f32::INFINITY);
    let (mut max_x, mut max_y) = (f32::NEG_INFINITY, f32::NEG_INFINITY);
    for contour in &pen.contours {
        if contour.len() < 2 {
            continue;
        }
        for &(x, y) in contour {
            min_x = min_x.min(x);
            min_y = min_y.min(y);
            max_x = max_x.max(x);
            max_y = max_y.max(y);
        }
        for pair in contour.windows(2) {
            segments.push((pair[0].0, pair[0].1, pair[1].0, pair[1].1));
        }
        let first = contour[0];
        let last = contour[contour.len() - 1];
        if first != last {
            segments.push((last.0, last.1, first.0, first.1));
        }
    }
    if segments.is_empty()
        || !min_x.is_finite()
        || !max_x.is_finite()
        || !min_y.is_finite()
        || !max_y.is_finite()
    {
        return Some(OutlineGlyphBitmap {
            width: 0,
            height: 0,
            left: 0,
            top: 0,
            coverage: std::sync::Arc::from(Vec::new()),
        });
    }

    let left = min_x.floor() as i32;
    let right = max_x.ceil() as i32;
    let top = max_y.ceil() as i32;
    let bottom = min_y.floor() as i32;
    let width = right - left;
    let height = top - bottom;
    if width <= 0 || height <= 0 || width > 4096 || height > 4096 {
        return Some(OutlineGlyphBitmap {
            width: 0,
            height: 0,
            left: 0,
            top: 0,
            coverage: std::sync::Arc::from(Vec::new()),
        });
    }

    // Scanline fill (M3-57 review rounds 1–2): per
    // sub-row, collect segment crossings once with their
    // winding direction, sort, and add exact horizontal
    // overlap for every span whose winding number is
    // non-zero — TrueType's fill rule, so overlapping
    // contours fill instead of punching holes. Cost is
    // proportional to covered area, not pixels × samples.
    const SS: usize = 4;
    let mut accum = vec![0f32; (width as usize) * (height as usize)];
    let mut crossings: Vec<(f32, i32)> = Vec::new();
    for row in 0..height {
        for sub in 0..SS {
            let y = top as f32 - (row as f32 + (sub as f32 + 0.5) / SS as f32);
            crossings.clear();
            for &(x1, y1, x2, y2) in &segments {
                if (y1 <= y && y < y2) || (y2 <= y && y < y1) {
                    let winding = if y2 > y1 { 1 } else { -1 };
                    crossings.push((x1 + (y - y1) * (x2 - x1) / (y2 - y1), winding));
                }
            }
            crossings.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
            let mut winding: i32 = 0;
            for i in 0..crossings.len() {
                winding += crossings[i].1;
                if winding == 0 {
                    continue;
                }
                let x0 = crossings[i].0;
                let x1 = if i + 1 < crossings.len() {
                    crossings[i + 1].0
                } else {
                    x0
                };
                if x1 <= x0 {
                    continue;
                }
                let col0 = ((x0 - left as f32).floor().max(0.0)) as i32;
                let col1 = ((x1 - left as f32).ceil().min(width as f32)) as i32;
                for col in col0..col1 {
                    let px0 = left as f32 + col as f32;
                    let overlap = (x1.min(px0 + 1.0) - x0.max(px0)).max(0.0);
                    accum[(row as usize) * (width as usize) + col as usize] += overlap / SS as f32;
                }
            }
        }
    }
    let coverage: Vec<u8> = accum
        .iter()
        .map(|&v| (v.clamp(0.0, 1.0) * 255.0).round() as u8)
        .collect();
    Some(OutlineGlyphBitmap {
        width: width as u32,
        height: height as u32,
        left,
        top,
        coverage: std::sync::Arc::from(coverage),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_ascii_printable_have_glyphs() {
        for c in 0x20u8..=0x7E {
            assert!(glyph(c).is_some(), "missing glyph for 0x{c:02X}");
        }
    }

    #[test]
    fn unsupported_chars_return_none() {
        assert!(glyph(0x1F).is_none());
        assert!(glyph(0x7F).is_none());
        assert!(glyph(0xFF).is_none());
    }

    #[test]
    fn space_glyph_is_blank() {
        assert_eq!(space_glyph(), [0; GLYPH_WIDTH as usize]);
    }

    #[test]
    fn text_width_handles_empty() {
        assert_eq!(text_width(""), 0);
    }

    #[test]
    fn text_width_counts_advances() {
        // "Hi" -> 2 chars * 6 advance - 1 gap = 11
        assert_eq!(text_width("Hi"), 11);
        // "A" -> 6 - 1 = 5
        assert_eq!(text_width("A"), 5);
    }

    #[test]
    fn glyph_for_char_falls_back_to_space() {
        assert_eq!(glyph_for_char('A'), glyph(b'A').expect("A glyph"));
        assert_eq!(glyph_for_char(' '), space_glyph());
        // Non-ASCII and wide characters: space glyph, never a panic.
        assert_eq!(glyph_for_char('é'), space_glyph());
        assert_eq!(glyph_for_char('ア'), space_glyph());
        assert_eq!(glyph_for_char('\u{1F600}'), space_glyph());
    }

    #[test]
    fn outline_rasterises_bundled_latin1_and_space_is_empty() {
        use skrifa::MetadataProvider;
        let bytes = spiral_gyre::TextFont::default().face_bytes();
        let font = skrifa::FontRef::new(bytes).expect("bundled face parses");
        let e_acute = font.charmap().map('é').expect("bundle covers é");
        let bitmap = rasterize_outline(bytes, e_acute.to_u32(), 32.0).expect("rasterises");
        assert!(bitmap.width > 0 && bitmap.height > 0, "{bitmap:?}");
        assert!(
            bitmap.coverage.iter().any(|&c| c > 0),
            "é must draw ink (the bitmap font drew it blank)"
        );
        assert_eq!(
            bitmap.coverage.len(),
            (bitmap.width * bitmap.height) as usize
        );
        let space = font.charmap().map(' ').expect("bundle covers space");
        let blank = rasterize_outline(bytes, space.to_u32(), 32.0).expect("space rasterises");
        assert_eq!(blank.coverage.len(), 0, "space has no outline ink");
        // Smooth at size: a larger em gives a larger mask.
        let small = rasterize_outline(bytes, e_acute.to_u32(), 8.0).expect("small rasterises");
        assert!(
            bitmap.width > small.width,
            "32px mask wider than 8px mask: {} vs {}",
            bitmap.width,
            small.width
        );
        assert!(rasterize_outline(b"not a font", 1, 16.0).is_none());
    }

    #[test]
    fn huge_sizes_are_bounded_and_still_visible() {
        // M3-57 review round 1: page-controlled font-size
        // must not allocate quadratically or blank out.
        // The scanline fill plus the 512px raster cap with
        // bounded upscale keeps 2048px/4096px requests
        // quick, capped, and drawn.
        use skrifa::MetadataProvider;
        let bytes = spiral_gyre::TextFont::default().face_bytes();
        let font = skrifa::FontRef::new(bytes).expect("bundled face parses");
        let h = font.charmap().map('H').expect("bundle covers H");
        let at_cap = rasterize_outline(bytes, h.to_u32(), MAX_RASTER_PX).expect("cap rasterises");
        for px in [2048.0f32, 4096.0, 100_000.0] {
            let bitmap = rasterize_outline(bytes, h.to_u32(), px).expect("huge rasterises");
            assert!(
                (bitmap.width as usize) * (bitmap.height as usize) <= MAX_MASK_PIXELS,
                "{px}px mask {}x{} exceeds pixel cap",
                bitmap.width,
                bitmap.height
            );
            assert!(
                bitmap.width > at_cap.width,
                "{px}px must draw larger than the 512px cap raster ({} vs {})",
                bitmap.width,
                at_cap.width
            );
            assert!(
                bitmap.coverage.iter().any(|&c| c > 0),
                "{px}px must draw visible ink, not blank"
            );
        }
    }
}
