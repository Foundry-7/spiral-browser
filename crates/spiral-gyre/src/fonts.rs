//! Bundled outline fonts (M3-57, ADR 0047): ten
//! subsetted Noto faces embedded in the binary (Noto Sans
//! Mono has no italic cut, so its oblique slots alias the
//! upright faces), the resolved text-font descriptor
//! layout and paint carry, and shaped measurement over
//! the same faces the rasteriser draws.
//!
//! The faces live here (not in `spiral-render`) because
//! layout measurement is Gyre's job and paint/render both
//! already depend on Gyre; embedding them also means a
//! confined renderer needs no font file-read sandbox rule
//! — the bytes arrive with the executable. See
//! `assets/fonts/README.md` for provenance and the
//! subsetting command.

use spiral_fmt::Value;
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

/// Generic family a `font-family` list resolves to. The
/// CSS initial value is user-agent dependent; this engine
/// defaults to sans-serif.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum GenericFamily {
    /// Sans-serif (the default).
    #[default]
    Sans,
    /// Serif.
    Serif,
    /// Monospace.
    Mono,
}

/// A resolved text font: family plus the two face axes the
/// bundle carries. Carried by text lines from layout
/// through paint to the rasteriser so the face drawn is
/// the face measured.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct TextFont {
    /// Generic family.
    pub family: GenericFamily,
    /// Bold face (weight ≥ 600).
    pub bold: bool,
    /// Oblique/italic face.
    pub italic: bool,
}

/// Units per em of every bundled face (asserted in tests
/// against each face's metrics).
pub const UNITS_PER_EM: f32 = 1000.0;

const SANS: &[u8] = include_bytes!("../assets/fonts/NotoSans.ttf");
const SANS_BOLD: &[u8] = include_bytes!("../assets/fonts/NotoSans-Bold.ttf");
const SANS_OBLIQUE: &[u8] = include_bytes!("../assets/fonts/NotoSans-Italic.ttf");
const SANS_BOLD_OBLIQUE: &[u8] = include_bytes!("../assets/fonts/NotoSans-BoldItalic.ttf");
const SERIF: &[u8] = include_bytes!("../assets/fonts/NotoSerif.ttf");
const SERIF_BOLD: &[u8] = include_bytes!("../assets/fonts/NotoSerif-Bold.ttf");
const SERIF_ITALIC: &[u8] = include_bytes!("../assets/fonts/NotoSerif-Italic.ttf");
const SERIF_BOLD_ITALIC: &[u8] = include_bytes!("../assets/fonts/NotoSerif-BoldItalic.ttf");
const MONO: &[u8] = include_bytes!("../assets/fonts/NotoSansMono.ttf");
const MONO_BOLD: &[u8] = include_bytes!("../assets/fonts/NotoSansMono-Bold.ttf");
// Noto Sans Mono ships no italic cut: the oblique slots
// alias the upright faces (mono italic draws upright;
// recorded in ADR 0047).
const MONO_OBLIQUE: &[u8] = MONO;
const MONO_BOLD_OBLIQUE: &[u8] = MONO_BOLD;

/// Every bundled face, indexed by [`TextFont::face_index`].
const FACES: [&[u8]; 12] = [
    SANS,
    SANS_BOLD,
    SANS_OBLIQUE,
    SANS_BOLD_OBLIQUE,
    SERIF,
    SERIF_BOLD,
    SERIF_ITALIC,
    SERIF_BOLD_ITALIC,
    MONO,
    MONO_BOLD,
    MONO_OBLIQUE,
    MONO_BOLD_OBLIQUE,
];

impl TextFont {
    /// Index into the bundled face table for this exact
    /// descriptor.
    #[must_use]
    pub fn face_index(self) -> usize {
        let family = match self.family {
            GenericFamily::Sans => 0,
            GenericFamily::Serif => 4,
            GenericFamily::Mono => 8,
        };
        family + usize::from(self.bold) + 2 * usize::from(self.italic)
    }

    /// Font bytes of this descriptor's exact face.
    #[must_use]
    pub fn face_bytes(self) -> &'static [u8] {
        FACES[self.face_index()]
    }

    /// Ordered fallback faces for shaping a run in this
    /// font: the exact face first, then the regular faces,
    /// then bold, oblique and bold-oblique faces of each
    /// family (deduplicated). [`crate::text::shape`] picks
    /// the first face covering each run, and the returned
    /// order is the index space of each glyph's
    /// `font_index`.
    #[must_use]
    pub fn fallback_faces(self) -> Vec<&'static [u8]> {
        let exact = self.face_index();
        let mut order = vec![exact];
        for base in [0usize, 4, 8] {
            for offset in [0usize, 1, 2, 3] {
                let idx = base + offset;
                if idx != exact {
                    order.push(idx);
                }
            }
        }
        order.iter().map(|&idx| FACES[idx]).collect()
    }

    /// Resolve a descriptor from cascaded `font-family`,
    /// `font-weight` and `font-style` values (`None` keeps
    /// the default for that axis).
    #[must_use]
    pub fn from_values(
        family: Option<&Value>,
        weight: Option<&Value>,
        style: Option<&Value>,
    ) -> Self {
        Self {
            family: family.and_then(generic_family).unwrap_or_default(),
            bold: weight.is_some_and(is_bold_weight),
            italic: style.is_some_and(is_italic_style),
        }
    }
}

/// First recognised generic family in a `font-family`
/// value: the generic keywords, plus a small set of common
/// named families mapped onto them. Unrecognised lists
/// resolve to `None` (the caller keeps the default).
fn generic_family(value: &Value) -> Option<GenericFamily> {
    match value {
        Value::List(parts) => {
            // The CSS parser drops commas and splits
            // unquoted multi-word names into one keyword
            // per word (`Times New Roman` arrives as
            // three keywords), so names are matched
            // longest-first at each position before
            // falling through to later list items
            // (M3-57 review rounds 1–2: `DejaVu Sans
            // Mono, serif` must resolve to Mono, not to
            // the later serif).
            let names: Vec<String> = parts
                .iter()
                .filter_map(|part| match part {
                    Value::Keyword(name) | Value::String(name) => Some(
                        name.trim()
                            .trim_matches('"')
                            .trim_matches('\'')
                            .to_ascii_lowercase(),
                    ),
                    _ => None,
                })
                .collect();
            for start in 0..names.len() {
                for end in (start + 1..=names.len()).rev() {
                    if let Some(found) = known_family(&names[start..end].join(" ")) {
                        return Some(found);
                    }
                }
            }
            None
        }
        Value::Keyword(name) | Value::String(name) => {
            let name = name.trim().trim_matches('"').trim_matches('\'');
            known_family(&name.to_ascii_lowercase())
        }
        _ => None,
    }
}

fn known_family(lower: &str) -> Option<GenericFamily> {
    match lower {
        "serif" | "times" | "times new roman" | "georgia" | "garamond" | "libre baskerville"
        | "playfair display" | "merriweather" => Some(GenericFamily::Serif),
        "monospace" | "ui-monospace" | "courier" | "courier new" | "consolas" | "menlo"
        | "monaco" | "dejavu sans mono" => Some(GenericFamily::Mono),
        "sans-serif" | "sansserif" | "system-ui" | "ui-sans-serif" | "arial" | "helvetica"
        | "verdana" | "tahoma" | "segoe ui" | "dejavu sans" | "ubuntu" | "roboto" | "open sans"
        | "noto sans" => Some(GenericFamily::Sans),
        _ => None,
    }
}

fn is_bold_weight(value: &Value) -> bool {
    match value {
        Value::List(parts) => parts.first().is_some_and(is_bold_weight),
        Value::Number(n) => *n >= 600.0,
        Value::Keyword(kw) => kw.eq_ignore_ascii_case("bold") || kw.eq_ignore_ascii_case("bolder"),
        _ => false,
    }
}

fn is_italic_style(value: &Value) -> bool {
    match value {
        Value::List(parts) => parts.first().is_some_and(is_italic_style),
        Value::Keyword(kw) => {
            kw.eq_ignore_ascii_case("italic") || kw.eq_ignore_ascii_case("oblique")
        }
        _ => false,
    }
}

/// (ascent, descent) of `font`'s exact face in ems, from
/// the face's scaled metrics (M3-57 review round 1):
/// paint sizes `DrawText` bounds from these so outline
/// ink — ascenders above the band top origin's baseline
/// and descenders below it — stays inside the bounds
/// tile filtering uses. Cached per face index.
#[must_use]
pub fn ascent_descent_em(font: TextFont) -> (f32, f32) {
    use skrifa::MetadataProvider;
    static EXTENTS: OnceLock<[(f32, f32); 12]> = OnceLock::new();
    let extents = EXTENTS.get_or_init(|| {
        let mut out = [(0.8f32, 0.2f32); 12];
        for (idx, bytes) in FACES.iter().enumerate() {
            if let Ok(face) = skrifa::FontRef::new(bytes) {
                let metrics = face.metrics(
                    skrifa::instance::Size::new(UNITS_PER_EM),
                    skrifa::instance::LocationRef::default(),
                );
                if metrics.units_per_em > 0 {
                    out[idx] = (
                        metrics.ascent / f32::from(metrics.units_per_em),
                        metrics.descent.abs() / f32::from(metrics.units_per_em),
                    );
                }
            }
        }
        out
    });
    extents[font.face_index()]
}

/// Shaped width of `text` in ems (font units divided by
/// [`UNITS_PER_EM`]) under `font`, shaping with the same
/// fallback faces the rasteriser draws. Results are
/// cached per (font, text): layout re-measures the same
/// words across intrinsic and real passes. The cache is
/// keyed by face first so a hit borrows the text instead
/// of allocating a copy of it as a lookup key (M3-86:
/// every measured word pays the lookup).
#[must_use]
pub fn shaped_width_em(text: &str, font: TextFont) -> f32 {
    if text.is_empty() {
        return 0.0;
    }
    let face = font.face_index();
    if let Some(width) = width_cache().lock().ok().and_then(|cache| {
        cache
            .get(&face)
            .and_then(|by_text| by_text.get(text))
            .copied()
    }) {
        return width;
    }
    let faces = font.fallback_faces();
    let glyphs = crate::text::shape(text, &faces, 0);
    let width = glyphs
        .iter()
        .map(|glyph| glyph.advance_x as f32 / UNITS_PER_EM)
        .sum();
    if let Ok(mut cache) = width_cache().lock() {
        let by_text = cache.entry(face).or_default();
        if by_text.len() >= 16384 {
            by_text.clear();
        }
        by_text.insert(text.to_string(), width);
    }
    width
}

fn width_cache() -> &'static Mutex<HashMap<usize, HashMap<String, f32>>> {
    static CACHE: OnceLock<Mutex<HashMap<usize, HashMap<String, f32>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Shaped width of `text` in pixels at `font_size`.
#[must_use]
pub fn shaped_width_px(text: &str, font: TextFont, font_size: f32) -> f32 {
    shaped_width_em(text, font) * font_size
}

#[cfg(test)]
mod tests {
    use super::*;
    use skrifa::{instance::Size, MetadataProvider};

    #[test]
    fn every_face_parses_with_expected_upem() {
        for (idx, bytes) in FACES.iter().enumerate() {
            let font =
                skrifa::FontRef::new(bytes).unwrap_or_else(|_| panic!("face {idx} must parse"));
            let metrics = font.metrics(Size::new(16.0), skrifa::instance::LocationRef::default());
            assert_eq!(f32::from(metrics.units_per_em), UNITS_PER_EM, "face {idx}");
        }
    }

    #[test]
    fn face_index_covers_all_axes() {
        let cases = [
            (TextFont::default(), 0),
            (
                TextFont {
                    bold: true,
                    ..TextFont::default()
                },
                1,
            ),
            (
                TextFont {
                    italic: true,
                    ..TextFont::default()
                },
                2,
            ),
            (
                TextFont {
                    bold: true,
                    italic: true,
                    ..TextFont::default()
                },
                3,
            ),
            (
                TextFont {
                    family: GenericFamily::Serif,
                    ..TextFont::default()
                },
                4,
            ),
            (
                TextFont {
                    family: GenericFamily::Mono,
                    bold: true,
                    italic: true,
                },
                11,
            ),
        ];
        for (font, expected) in cases {
            assert_eq!(font.face_index(), expected, "{font:?}");
            assert_eq!(font.face_bytes(), FACES[expected]);
        }
    }

    #[test]
    fn fallback_faces_put_exact_face_first_without_duplicates() {
        let font = TextFont {
            family: GenericFamily::Mono,
            bold: true,
            italic: false,
        };
        let faces = font.fallback_faces();
        assert_eq!(faces.len(), 12);
        assert_eq!(faces[0], MONO_BOLD);
        // Distinct embedded files: 10 (mono oblique slots
        // alias the upright mono faces).
        let mut ptrs: Vec<usize> = faces.iter().map(|f| f.as_ptr() as usize).collect();
        ptrs.sort_unstable();
        ptrs.dedup();
        assert_eq!(ptrs.len(), 10, "mono oblique slots alias upright faces");
    }

    #[test]
    fn family_resolution_maps_generics_and_common_names() {
        let serif = TextFont::from_values(Some(&Value::Keyword("serif".to_string())), None, None);
        assert_eq!(serif.family, GenericFamily::Serif);
        let list = Value::List(vec![
            Value::String("Unknown Family".to_string()),
            Value::Keyword("monospace".to_string()),
        ]);
        let mono = TextFont::from_values(Some(&list), None, None);
        assert_eq!(mono.family, GenericFamily::Mono);
        let named = TextFont::from_values(
            Some(&Value::String("Georgia".to_string())),
            Some(&Value::Number(700.0)),
            Some(&Value::Keyword("italic".to_string())),
        );
        assert_eq!(
            named,
            TextFont {
                family: GenericFamily::Serif,
                bold: true,
                italic: true,
            }
        );
        let light = TextFont::from_values(
            None,
            Some(&Value::Number(300.0)),
            Some(&Value::Keyword("normal".to_string())),
        );
        assert_eq!(light, TextFont::default());
        // Unquoted multi-word names arrive as one keyword
        // per word (review round 1): joined matching must
        // still resolve them.
        let unquoted = Value::List(vec![
            Value::Keyword("dejavu".to_string()),
            Value::Keyword("sans".to_string()),
            Value::Keyword("mono".to_string()),
        ]);
        assert_eq!(
            TextFont::from_values(Some(&unquoted), None, None).family,
            GenericFamily::Mono
        );
        let times = Value::List(vec![
            Value::Keyword("times".to_string()),
            Value::Keyword("new".to_string()),
            Value::Keyword("roman".to_string()),
        ]);
        assert_eq!(
            TextFont::from_values(Some(&times), None, None).family,
            GenericFamily::Serif
        );
        // Joined multi-word match at an earlier position
        // beats a later generic keyword (round 2).
        let mono_then_serif = Value::List(vec![
            Value::Keyword("dejavu".to_string()),
            Value::Keyword("sans".to_string()),
            Value::Keyword("mono".to_string()),
            Value::Keyword("serif".to_string()),
        ]);
        assert_eq!(
            TextFont::from_values(Some(&mono_then_serif), None, None).family,
            GenericFamily::Mono
        );
    }

    #[test]
    fn ascent_descent_cover_outline_extents() {
        for family in [
            GenericFamily::Sans,
            GenericFamily::Serif,
            GenericFamily::Mono,
        ] {
            let (ascent, descent) = ascent_descent_em(TextFont {
                family,
                ..TextFont::default()
            });
            assert!(ascent > 0.7 && ascent < 1.1, "ascent {ascent}");
            assert!(descent > 0.15 && descent < 0.45, "descent {descent}");
            assert!(
                ascent + descent > 1.05,
                "extent must exceed the old 1em box: {ascent}+{descent}"
            );
        }
    }

    #[test]
    fn shaped_widths_cover_latin1_greek_and_cyrillic() {
        let sans = TextFont::default();
        // é, Greek alpha and Cyrillic el all have real
        // advances in the bundle (the bitmap font drew
        // them blank).
        for text in ["é", "α", "ж", "W", "ii"] {
            let width = shaped_width_em(text, sans);
            assert!(width > 0.0, "{text:?} must have positive width");
        }
        // Monospace advances are uniform.
        let mono = TextFont {
            family: GenericFamily::Mono,
            ..TextFont::default()
        };
        let w = shaped_width_em("i", mono);
        let m = shaped_width_em("m", mono);
        assert!((w - m).abs() < 1e-6, "mono i/m widths {w} vs {m}");
        // Bold and italic are real faces with their own
        // advances, not the regular face's.
        let regular = shaped_width_em("Hello", sans);
        let bold = shaped_width_em(
            "Hello",
            TextFont {
                bold: true,
                ..TextFont::default()
            },
        );
        assert!(regular > 0.0 && bold > 0.0 && (regular - bold).abs() > 1e-6);
    }
}
