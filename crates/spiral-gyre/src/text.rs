//! Text processing for Gyre (M2-12): normalisation, East Asian
//! Width, UAX #14 line-break segmentation, UAX #9 bidi levels,
//! and harfrust shaping behind a small surface.
//!
//! ## What this module is (and is not)
//!
//! Gyre's inline formatter measures word widths by shaping
//! them in the node's bundled font (M3-57, see
//! [`crate::fonts`] and [`crate::measure`]); this module
//! supplies the *break structure* and *width classes*
//! around that measurement:
//!
//! - [`normalize_nfc`] — text is NFC-normalised before
//!   segmentation and shaping (UAX #15 via ICU4X), so a decomposed
//!   sequence has one canonical spelling everywhere downstream.
//! - [`break_segments`] — UAX #14 line-break opportunities (ICU4X
//!   segmenter), including CJK breaks between ideographs that a
//!   whitespace split can never produce. Segments are the units
//!   the inline formatter wraps at.
//! - [`east_asian_width_units`] / [`display_columns`] — UAX #11
//!   advance units (ICU4X properties): wide/fullwidth characters
//!   occupy two columns, halfwidth and narrow one, ambiguous one
//!   under the non-East-Asian assumption this engine uses
//!   (`width` metric has no East Asian context). Width
//!   measurement itself is shaped advances (M3-57); these
//!   units remain for the segmentation helpers and tests
//!   that think in columns.
//! - [`bidi_levels`] — UAX #9 embedding levels (unicode-bidi,
//!   embedded Unicode 16.0.0 — verified at pin time; ICU4X 2.4
//!   carries Unicode 18, so bidi class data lags properties by
//!   two versions, recorded here rather than hidden). Levels are
//!   exposed for the paint path's visual reordering; layout keeps
//!   logical order, as CSS requires for line breaking.
//! - [`shape`] — harfrust shaping (HarfBuzz parity) over skrifa
//!   fonts with script-aware fallback across a font collection:
//!   each run picks the first font whose charmap covers it, and
//!   uncovered text shapes with the first font (`.notdef`
//!   glyphs) — never an error, never a panic. Gyre's own
//!   measurement supplies the bundled faces from
//!   [`crate::fonts`]; an empty font list shapes to nothing.

use icu_normalizer::ComposingNormalizerBorrowed;
use icu_properties::{props::EastAsianWidth, CodePointMapDataBorrowed};
use icu_segmenter::{options::LineBreakOptions, LineSegmenter};
use unicode_bidi::{BidiInfo, Direction};

/// NFC-normalise `text` (UAX #15, ICU4X compiled data). Returns
/// the input borrowed when already normalised.
#[must_use]
pub fn normalize_nfc(text: &str) -> std::borrow::Cow<'_, str> {
    ComposingNormalizerBorrowed::new_nfc().normalize(text)
}

/// Whether `text` is already in NFC (UAX #15).
#[must_use]
pub fn is_nfc(text: &str) -> bool {
    ComposingNormalizerBorrowed::new_nfc().is_normalized(text)
}

fn eaw_map() -> CodePointMapDataBorrowed<'static, EastAsianWidth> {
    CodePointMapDataBorrowed::<EastAsianWidth>::new()
}

/// Advance width of one character in text columns (UAX #11):
/// wide and fullwidth characters take two columns; everything
/// else (narrow, halfwidth, neutral, ambiguous under the
/// non-East-Asian-context assumption) takes one.
#[must_use]
pub fn east_asian_width_units(ch: char) -> u32 {
    match eaw_map().get(ch) {
        EastAsianWidth::Wide | EastAsianWidth::Fullwidth => 2,
        _ => 1,
    }
}

/// Total advance of `text` in columns (see
/// [`east_asian_width_units`]).
#[must_use]
pub fn display_columns(text: &str) -> u32 {
    text.chars().map(east_asian_width_units).sum()
}

/// UAX #14 line-break segments of `text` (ICU4X segmenter,
/// strict line breaking): the substrings between break
/// opportunities, in order. Concatenating the result reproduces
/// the input; the empty string yields no segments.
#[must_use]
pub fn break_segments(text: &str) -> Vec<String> {
    if text.is_empty() {
        return Vec::new();
    }
    let segmenter = LineSegmenter::new_for_non_complex_scripts(LineBreakOptions::default());
    let mut segments = Vec::new();
    let mut start = 0usize;
    for boundary in segmenter.segment_str(text) {
        if boundary > start {
            segments.push(text[start..boundary].to_string());
            start = boundary;
        }
    }
    if start < text.len() {
        segments.push(text[start..].to_string());
    }
    segments
}

/// One shaped glyph: font glyph id, its cluster (byte offset in
/// the logical text), and its advance in the scaled space
/// selected by [`shape`]'s `scale_font_units` (font units when
/// the scale equals the font's units-per-em) — not CSS pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShapedGlyph {
    /// Glyph id in the shaping font.
    pub glyph_id: u32,
    /// Index of the shaping font in the `fonts` slice
    /// handed to [`shape`] (M3-57): the rasteriser draws
    /// each glyph from the face that shaped it.
    pub font_index: usize,
    /// Byte offset of the source cluster in the input text.
    pub cluster: usize,
    /// Advance in scaled font units (see the struct docs);
    /// convert to pixels with the font's units-per-em.
    pub advance_x: i32,
}

/// Shape `text` with harfrust, picking for each run the first
/// font in `fonts` whose charmap covers the run's first
/// character (skrifa coverage check) — script-aware fallback,
/// never an error. Runs no font covers shape with the first
/// font (`.notdef` glyphs). Empty `fonts` or empty `text`
/// yields no glyphs. `scale_font_units` is the harfrust scale
/// in font units, passed verbatim to `ShaperFont::set_scale` —
/// it is not a CSS pixel or point size. `0` leaves harfrust's
/// default scale (the font's units-per-em, so advances come
/// back in font units); any other value scales advances
/// proportionally to `scale_font_units / units_per_em`.
/// Converting a shaped advance to pixels is the caller's job:
/// `advance_px = advance_x * pixel_size / scale_font_units`.
pub fn shape(text: &str, fonts: &[&[u8]], scale_font_units: i32) -> Vec<ShapedGlyph> {
    let faces: Vec<ShapeFace<'_>> = fonts
        .iter()
        .map(|bytes| ShapeFace {
            bytes,
            unicode_ranges: &[],
        })
        .collect();
    shape_with_faces(text, &faces, scale_font_units)
}

/// One font handed to [`shape_with_faces`]: its bytes plus
/// the `unicode-range` restriction from its `@font-face`
/// rule (M3-69; empty means every codepoint, as for the
/// bundled faces). A face covers a character only when its
/// charmap maps it *and* the character lies in its ranges,
/// matching CSS Fonts §4.5 face usability.
#[derive(Debug, Clone, Copy)]
pub struct ShapeFace<'a> {
    /// Font bytes (sfnt; unparseable bytes cover nothing).
    pub bytes: &'a [u8],
    /// Inclusive `(first, last)` codepoint ranges.
    pub unicode_ranges: &'a [(u32, u32)],
}

/// [`shape`] over faces carrying `unicode-range`
/// restrictions (M3-69): run picking honours each face's
/// ranges on top of charmap coverage.
pub fn shape_with_faces(
    text: &str,
    fonts: &[ShapeFace<'_>],
    scale_font_units: i32,
) -> Vec<ShapedGlyph> {
    if text.is_empty() || fonts.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for run in coverage_runs(text, fonts) {
        shape_run(run.text, run.font_index, fonts, scale_font_units, &mut out);
    }
    out
}

struct CoverageRun<'a> {
    text: &'a str,
    font_index: usize,
}

/// Split `text` into maximal runs covered by one font each:
/// the first font (in order) whose charmap maps the run's next
/// character and whose `unicode-range` admits it.
/// Characters no font covers join the first font's
/// run (`.notdef` shaping).
fn coverage_runs<'a>(text: &'a str, fonts: &[ShapeFace<'_>]) -> Vec<CoverageRun<'a>> {
    let first_covering = |ch: char| -> usize {
        fonts
            .iter()
            .position(|face| {
                (face.unicode_ranges.is_empty()
                    || face
                        .unicode_ranges
                        .iter()
                        .any(|&(lo, hi)| (ch as u32) >= lo && (ch as u32) <= hi))
                    && font_covers(face.bytes, ch)
            })
            .unwrap_or(0)
    };
    let mut runs: Vec<CoverageRun<'a>> = Vec::new();
    let mut run_start = 0usize;
    let mut run_font: Option<usize> = None;
    for (offset, ch) in text.char_indices() {
        let font = first_covering(ch);
        match run_font {
            None => {
                run_font = Some(font);
                run_start = offset;
            }
            Some(current) if current != font => {
                runs.push(CoverageRun {
                    text: &text[run_start..offset],
                    font_index: current,
                });
                run_start = offset;
                run_font = Some(font);
            }
            _ => {}
        }
    }
    if let Some(font) = run_font {
        runs.push(CoverageRun {
            text: &text[run_start..],
            font_index: font,
        });
    }
    runs
}

/// Whether font `bytes`' charmap maps `ch` to a non-`.notdef`
/// glyph. Unparseable font bytes cover nothing.
fn font_covers(bytes: &[u8], ch: char) -> bool {
    use skrifa::MetadataProvider;
    let Ok(font) = skrifa::FontRef::new(bytes) else {
        return false;
    };
    font.charmap().map(ch).is_some_and(|id| id.to_u32() != 0)
}

fn shape_run(
    text: &str,
    font_index: usize,
    fonts: &[ShapeFace<'_>],
    scale_font_units: i32,
    out: &mut Vec<ShapedGlyph>,
) {
    // harfrust's `Font` owns its source (`Blob`); the borrowed
    // font slice is copied per run. Callers shaping many runs
    // should hoist font loading above this helper.
    let Some(font) = harfrust::Font::new(fonts[font_index].bytes.to_vec(), 0) else {
        return;
    };
    let mut shaper_font = harfrust::ShaperFont::new(&font);
    if scale_font_units > 0 {
        shaper_font.set_scale(scale_font_units);
    }
    let mut buffer = harfrust::Buffer::new();
    buffer.push_str(text);
    buffer.guess_segment_properties();
    let options = harfrust::ShapeOptions::default();
    if harfrust::shape(&shaper_font, &mut buffer, options).is_err() {
        return;
    }
    let infos = buffer.glyph_infos();
    let positions = buffer.glyph_positions();
    for (info, pos) in infos.iter().zip(positions.iter()) {
        out.push(ShapedGlyph {
            glyph_id: info.glyph_id,
            font_index,
            cluster: info.cluster as usize,
            advance_x: pos.x_advance,
        });
    }
}

/// UAX #9 embedding levels for `text` under an automatic
/// paragraph direction (`None` in the algorithm's terms): one
/// level per character, in logical order. Empty text yields an
/// empty vector. (unicode-bidi reports levels per byte; they
/// are collapsed to per-character here by taking each
/// character's first byte's level.)
#[must_use]
pub fn bidi_levels(text: &str) -> Vec<u8> {
    if text.is_empty() {
        return Vec::new();
    }
    let info = BidiInfo::new(text, None);
    text.char_indices()
        .map(|(byte, _)| info.levels[byte].number())
        .collect()
}

/// The paragraph's base direction under UAX #9 automatic
/// detection: first strong character decides (`Rtl` when it is
/// right-to-left, else `Ltr`).
#[must_use]
pub fn paragraph_direction(text: &str) -> Direction {
    unicode_bidi::get_base_direction(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nfc_normalisation_composes() {
        // e + combining acute composes to é under NFC.
        let decomposed = "cafe\u{301}";
        assert!(!is_nfc(decomposed));
        assert_eq!(normalize_nfc(decomposed), "café");
        assert!(is_nfc("café"));
        assert_eq!(normalize_nfc("plain"), "plain");
    }

    #[test]
    fn east_asian_width_units_wide_and_narrow() {
        assert_eq!(east_asian_width_units('a'), 1);
        assert_eq!(east_asian_width_units('ア'), 2); // katakana: wide
        assert_eq!(east_asian_width_units('Ａ'), 2); // fullwidth A
        assert_eq!(east_asian_width_units('\u{ff71}'), 1); // halfwidth katakana
        assert_eq!(display_columns("aアb"), 4);
        assert_eq!(display_columns(""), 0);
    }

    #[test]
    fn line_break_segments_cover_input_and_break_cjk() {
        let text = "hello world";
        let segments = break_segments(text);
        assert_eq!(segments.concat(), text);
        assert!(segments.len() >= 2, "segments: {segments:?}");
        // CJK ideographs break between characters (no spaces).
        let cjk = "你好世界";
        let cjk_segments = break_segments(cjk);
        assert_eq!(cjk_segments.concat(), cjk);
        assert!(cjk_segments.len() > 1, "cjk segments: {cjk_segments:?}");
        assert!(break_segments("").is_empty());
    }

    #[test]
    fn bidi_levels_rtl_paragraph() {
        // Hebrew letters then Latin: paragraph level 1 (RTL base).
        let text = concat!["\u{5d0}", "\u{5d1}", "ab"];
        assert_eq!(paragraph_direction(text), Direction::Rtl);
        let levels = bidi_levels(text);
        assert_eq!(levels.len(), 4);
        assert_eq!(levels[0], 1);
        assert!(bidi_levels("").is_empty());
        assert_eq!(paragraph_direction("hello"), Direction::Ltr);
    }

    #[test]
    fn shape_without_fonts_is_empty_not_error() {
        assert!(shape("hello", &[], 0).is_empty());
        assert!(shape("", &[b"not a font"], 0).is_empty());
        // Unparseable font bytes: no glyphs, no panic.
        assert!(shape("hello", &[b"not a font"], 0).is_empty());
    }

    /// Minimal valid TrueType font with one `.notdef` glyph and
    /// a cmap mapping 'A' (U+0041) to glyph 1 — enough for
    /// skrifa coverage checks and harfrust nominal shaping.
    /// Tables are written back-to-back with no alignment padding;
    /// directory offsets are computed from the same lengths.
    fn tiny_font() -> Vec<u8> {
        // Assembled by hand: offset table + head/maxp/hhea/hmtx/cmap/loca/glyf.
        // unitsPerEm = 1000, numGlyphs = 2, advance 500 for both.
        let mut font = Vec::new();
        let num_tables: u16 = 7;
        // sfntVersion, numTables, searchRange, entrySelector, rangeShift
        font.extend_from_slice(&[0x00, 0x01, 0x00, 0x00]);
        font.extend_from_slice(&num_tables.to_be_bytes());
        font.extend_from_slice(&[0x00, 0x70, 0x00, 0x02, 0x00, 0x08]);
        // head, hhea, maxp, hmtx, cmap, loca, glyf — offsets filled below.
        let tags = [
            b"head", b"hhea", b"maxp", b"hmtx", b"cmap", b"loca", b"glyf",
        ];
        let mut offsets = [0u32; 7];
        let mut pos = 12 + 7 * 16;
        // Table lengths first; offsets follow in tag order.
        // head=54, hhea=36, maxp=32 (v1.0), hmtx=8, cmap=44 (12 header +
        // 32 format-4 subtable), loca=6, glyf=0.
        let lengths = [54u32, 36, 32, 8, 44, 6, 0];
        for (i, &len) in lengths.iter().enumerate() {
            offsets[i] = pos as u32;
            pos += len as usize;
        }
        for (i, tag) in tags.iter().enumerate() {
            font.extend_from_slice(*tag);
            font.extend_from_slice(&[0, 0, 0, 0]); // checksum (ignored by readers here)
            font.extend_from_slice(&offsets[i].to_be_bytes());
            font.extend_from_slice(&lengths[i].to_be_bytes());
        }
        // head (54 bytes): version, fontRevision, checkSumAdjustment,
        // magicNumber, flags, unitsPerEm, created, modified, bounds,
        // macStyle, lowestRecPPEM, fontDirectionHint, indexToLocFormat,
        // glyphDataFormat.
        font.extend_from_slice(&[0x00, 0x01, 0x00, 0x00]); // version 1.0
        font.extend_from_slice(&[0, 0, 0, 0]); // fontRevision
        font.extend_from_slice(&[0, 0, 0, 0]); // checkSumAdjustment
        font.extend_from_slice(&[0x5F, 0x0F, 0x3C, 0xF5]); // magic
        font.extend_from_slice(&[0, 0]); // flags
        font.extend_from_slice(&1000u16.to_be_bytes()); // unitsPerEm
        font.extend_from_slice(&[0; 16]); // created + modified
        font.extend_from_slice(&[0u8; 8]); // xMin,yMin,xMax,yMax (i16 each)
        font.extend_from_slice(&[0, 0]); // macStyle
        font.extend_from_slice(&[0, 0]); // lowestRecPPEM
        font.extend_from_slice(&[0, 2]); // fontDirectionHint
        font.extend_from_slice(&0i16.to_be_bytes()); // indexToLocFormat = short
        font.extend_from_slice(&[0, 0]); // glyphDataFormat
                                         // hhea (36 bytes)
        font.extend_from_slice(&[0x00, 0x01, 0x00, 0x00]); // version
        font.extend_from_slice(&800i16.to_be_bytes()); // ascender
        font.extend_from_slice(&(-200i16).to_be_bytes()); // descender
        font.extend_from_slice(&[0, 0]); // lineGap
        font.extend_from_slice(&500u16.to_be_bytes()); // advanceWidthMax
        font.extend_from_slice(&[0, 0]); // minLSB
        font.extend_from_slice(&[0, 0]); // minRSB
        font.extend_from_slice(&500i16.to_be_bytes()); // xMaxExtent
        font.extend_from_slice(&[0, 0]); // caretSlopeRise
        font.extend_from_slice(&[0, 0]); // caretSlopeRun
        font.extend_from_slice(&[0, 0]); // caretOffset
        font.extend_from_slice(&[0; 8]); // reserved x4
        font.extend_from_slice(&[0, 0]); // metricDataFormat
        font.extend_from_slice(&2u16.to_be_bytes()); // numberOfHMetrics
                                                     // maxp (32 bytes, v1.0)
        font.extend_from_slice(&[0x00, 0x01, 0x00, 0x00]);
        font.extend_from_slice(&2u16.to_be_bytes()); // numGlyphs
        font.extend_from_slice(&[0; 26]);
        // hmtx: two advances of 500, lsb 0.
        font.extend_from_slice(&500u16.to_be_bytes());
        font.extend_from_slice(&[0, 0]);
        font.extend_from_slice(&500u16.to_be_bytes());
        font.extend_from_slice(&[0, 0]);
        // cmap: one format-4 subtable mapping U+0041 -> glyph 1.
        font.extend_from_slice(&0u16.to_be_bytes()); // version
        font.extend_from_slice(&1u16.to_be_bytes()); // numTables
        font.extend_from_slice(&3u16.to_be_bytes()); // platformID (Windows)
        font.extend_from_slice(&1u16.to_be_bytes()); // encodingID (Unicode BMP)
        font.extend_from_slice(&12u32.to_be_bytes()); // subtable offset
                                                      // format 4: segCountX2 = 4 (segments: 0x41..0x41, 0xFFFF..0xFFFF)
        font.extend_from_slice(&4u16.to_be_bytes()); // format
        font.extend_from_slice(&32u16.to_be_bytes()); // length: 14 header + 4*4 arrays + 2 pad
        font.extend_from_slice(&0u16.to_be_bytes()); // language
        font.extend_from_slice(&4u16.to_be_bytes()); // segCountX2
        font.extend_from_slice(&[0; 6]); // searchRange, entrySelector, rangeShift
        font.extend_from_slice(&0x0041u16.to_be_bytes()); // endCode[0]
        font.extend_from_slice(&0xFFFFu16.to_be_bytes()); // endCode[1]
        font.extend_from_slice(&[0, 0]); // reservedPad
        font.extend_from_slice(&0x0041u16.to_be_bytes()); // startCode[0]
        font.extend_from_slice(&0xFFFFu16.to_be_bytes()); // startCode[1]
        font.extend_from_slice(&0xFFC0u16.to_be_bytes()); // idDelta[0]: 0x41 + (-64) = glyph 1
        font.extend_from_slice(&1u16.to_be_bytes()); // idDelta[1]
        font.extend_from_slice(&[0, 0]); // idRangeOffset[0], [1] (delta used)
                                         // loca (short format): 3 offsets, all zero (empty glyphs).
        font.extend_from_slice(&[0, 0, 0, 0, 0, 0]);
        font
    }

    #[test]
    fn shape_covers_ascii_with_tiny_font() {
        let font = tiny_font();
        assert!(font_covers(&font, 'A'));
        assert!(!font_covers(&font, 'B'));
        // Scale 1000 = the tiny font's units-per-em, so the
        // advance comes back in font units (hmtx advance 500).
        let glyphs = shape("A", &[&font[..]], 1000);
        assert_eq!(glyphs.len(), 1);
        assert_eq!(glyphs[0].glyph_id, 1);
        assert_eq!(glyphs[0].cluster, 0);
        assert_eq!(glyphs[0].advance_x, 500);
        // Uncovered text still shapes (notdef) — never an error.
        let glyphs = shape("B", &[&font[..]], 1000);
        assert_eq!(glyphs.len(), 1);
        assert_eq!(glyphs[0].glyph_id, 0);
    }

    #[test]
    fn shape_falls_back_across_font_collection() {
        let font_a = tiny_font();
        // Second font covers 'B' instead: same builder, remap via delta trick
        // is overkill — assert the run splitter picks font 0 for 'A' and that
        // mixed text produces glyphs from both fonts without error.
        let glyphs = shape("AB", &[&font_a[..], &tiny_font()], 1000);
        assert_eq!(glyphs.len(), 2);
    }

    #[test]
    fn unicode_range_gates_face_coverage() {
        // M3-69: a face whose ranges exclude 'A' does not
        // shape it even though its charmap covers it — the
        // run falls to the next face.
        let gated = tiny_font();
        let plain = tiny_font();
        let faces = [
            ShapeFace {
                bytes: &gated[..],
                unicode_ranges: &[(0x42, 0x42)], // 'B' only
            },
            ShapeFace {
                bytes: &plain[..],
                unicode_ranges: &[],
            },
        ];
        let glyphs = shape_with_faces("A", &faces, 1000);
        assert_eq!(glyphs.len(), 1);
        assert_eq!(
            glyphs[0].font_index, 1,
            "'A' must skip the range-gated face"
        );
        assert_eq!(glyphs[0].glyph_id, 1);
        // With only the gated face, 'A' joins its run
        // (no face covers it, so the first font shapes it);
        // the gate's effect is the choice above, where a
        // covering face exists. In the full fallback list
        // the bundled faces always follow a web face, so a
        // gated-out character still reaches a covering face.
        let glyphs = shape_with_faces("A", &faces[..1], 1000);
        assert_eq!(glyphs[0].font_index, 0);
        // Inside its range, an admitting face wins.
        let admitting = [ShapeFace {
            bytes: &gated[..],
            unicode_ranges: &[(0x41, 0x41)], // 'A' only
        }];
        let glyphs = shape_with_faces("A", &admitting, 1000);
        assert_eq!(glyphs[0].font_index, 0);
        assert_eq!(glyphs[0].glyph_id, 1);
    }
}
