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
//!
//! Web fonts (M3-69, ADR 0054): `@font-face` faces the
//! renderer downloaded for the current page register in
//! [`set_page_web_fonts`]'s per-page registry;
//! [`TextFont::from_values`] resolves a `font-family` list
//! naming a registered family to that face (the generic
//! family remains the fallback when the web face lacks a
//! character), and measurement and drawing shape over the
//! web faces before the bundle. The registry is replaced
//! wholesale per navigation — a renderer serves one site
//! at a time — and the previous registry is returned so a
//! rolled-back navigation can restore it.

use spiral_fmt::Value;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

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
    /// Registered web-font family id (M3-69): `0` when no
    /// `@font-face` family from the current page registry
    /// was named first in the `font-family` list. Ids are
    /// assigned by [`set_page_web_fonts`] in registration
    /// order and are meaningless across registries; a stale
    /// id simply misses and the generic family applies.
    pub webfont_id: u32,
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
    /// `font_index`. A web-font descriptor (M3-69) puts
    /// its registered faces first (best weight/style match
    /// first, then the rest of the family in registration
    /// order), then the bundled order for its generic
    /// family.
    #[must_use]
    pub fn fallback_faces(self) -> Vec<FaceRef> {
        let mut out: Vec<FaceRef> = Vec::new();
        if self.webfont_id != 0 {
            for face in registered_faces_for(self.webfont_id, self.bold, self.italic) {
                push_unique(&mut out, face);
            }
        }
        for idx in self.bundled_fallback_indices() {
            push_unique(&mut out, FaceRef::Bundled(FACES[idx]));
        }
        out
    }

    fn bundled_fallback_indices(self) -> Vec<usize> {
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
        order
    }

    /// Resolve a descriptor from cascaded `font-family`,
    /// `font-weight` and `font-style` values (`None` keeps
    /// the default for that axis). The family list is tried
    /// in order: the first name that is either a registered
    /// web-font family (M3-69) or a known generic/named
    /// family wins; a web-font winner keeps the first known
    /// generic in the list as its fallback family.
    #[must_use]
    pub fn from_values(
        family: Option<&Value>,
        weight: Option<&Value>,
        style: Option<&Value>,
    ) -> Self {
        let bold = weight.is_some_and(is_bold_weight);
        let italic = style.is_some_and(is_italic_style);
        let (generic, webfont_id) = family
            .map(resolve_family)
            .unwrap_or((GenericFamily::Sans, 0));
        Self {
            family: generic,
            bold,
            italic,
            webfont_id,
        }
    }
}

/// Resolve a `font-family` value to `(generic, webfont_id)`
/// (see [`TextFont::from_values`]).
fn resolve_family(value: &Value) -> (GenericFamily, u32) {
    let names: Vec<String> = match value {
        Value::List(parts) => parts
            .iter()
            .filter_map(|part| match part {
                Value::Keyword(name) | Value::String(name) => Some(normalise_family_name(name)),
                _ => None,
            })
            .collect(),
        Value::Keyword(name) | Value::String(name) => vec![normalise_family_name(name)],
        _ => Vec::new(),
    };
    // The CSS parser drops commas and splits unquoted
    // multi-word names into one keyword per word (`Times
    // New Roman` arrives as three keywords), so names are
    // matched longest-first at each position before
    // falling through to later list items (M3-57 review
    // rounds 1–2: `DejaVu Sans Mono, serif` must resolve
    // to Mono, not to the later serif).
    let generic_fallback = (0..names.len())
        .find_map(|start| {
            (start + 1..=names.len())
                .rev()
                .find_map(|end| known_family(&names[start..end].join(" ")))
        })
        .unwrap_or_default();
    for start in 0..names.len() {
        for end in (start + 1..=names.len()).rev() {
            let joined = names[start..end].join(" ");
            if let Some(id) = registry_family_id(&joined) {
                return (generic_fallback, id);
            }
            if let Some(found) = known_family(&joined) {
                return (found, 0);
            }
        }
    }
    (generic_fallback, 0)
}

/// Normalise a family name for matching: trim, strip one
/// pair of surrounding quotes, collapse whitespace runs,
/// lower-case (CSS family matching is case-insensitive).
fn normalise_family_name(name: &str) -> String {
    let trimmed = name.trim();
    let unquoted = if trimmed.len() >= 2
        && ((trimmed.starts_with('"') && trimmed.ends_with('"'))
            || (trimmed.starts_with('\'') && trimmed.ends_with('\'')))
    {
        &trimmed[1..trimmed.len() - 1]
    } else {
        trimmed.trim_matches('"').trim_matches('\'')
    };
    unquoted
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase()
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

/// One face in a [`TextFont::fallback_faces`] list: a
/// bundled face (static bytes) or a registered web face
/// (shared bytes plus its `unicode-range` restriction;
/// M3-69). Cheap to clone: the web variant shares its
/// allocations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FaceRef {
    /// A bundled face's bytes.
    Bundled(&'static [u8]),
    /// A web face's bytes and inclusive codepoint ranges
    /// (empty ranges cover everything).
    Web(Arc<[u8]>, Arc<[(u32, u32)]>),
}

impl FaceRef {
    /// The face's font bytes.
    #[must_use]
    pub fn as_slice(&self) -> &[u8] {
        match self {
            FaceRef::Bundled(bytes) => bytes,
            FaceRef::Web(bytes, _) => bytes,
        }
    }

    /// Inclusive `unicode-range` codepoint ranges (empty
    /// for bundled faces).
    #[must_use]
    pub fn unicode_ranges(&self) -> &[(u32, u32)] {
        match self {
            FaceRef::Bundled(_) => &[],
            FaceRef::Web(_, ranges) => ranges,
        }
    }

    /// Units per em from the face's metrics. Bundled faces
    /// share [`UNITS_PER_EM`] (asserted in tests); web
    /// faces carry their own (commonly 2048). Unparseable
    /// bytes report the bundled value — they cover no
    /// characters, so their advances shape as `.notdef`
    /// runs measured by other faces.
    #[must_use]
    pub fn units_per_em(&self) -> f32 {
        match self {
            FaceRef::Bundled(_) => UNITS_PER_EM,
            FaceRef::Web(bytes, _) => face_units_per_em(bytes).unwrap_or(UNITS_PER_EM),
        }
    }

    /// The [`crate::text::ShapeFace`] view of this face.
    #[must_use]
    pub fn shape_face(&self) -> crate::text::ShapeFace<'_> {
        crate::text::ShapeFace {
            bytes: self.as_slice(),
            unicode_ranges: self.unicode_ranges(),
        }
    }
}

fn push_unique(out: &mut Vec<FaceRef>, face: FaceRef) {
    let slice = face.as_slice();
    let key = (slice.as_ptr() as usize, slice.len());
    let present = out.iter().any(|existing| {
        let other = existing.as_slice();
        (other.as_ptr() as usize, other.len()) == key
    });
    if !present {
        out.push(face);
    }
}

fn face_units_per_em(bytes: &[u8]) -> Option<f32> {
    use skrifa::MetadataProvider;
    let face = skrifa::FontRef::new(bytes).ok()?;
    let metrics = face.metrics(
        skrifa::instance::Size::new(UNITS_PER_EM),
        skrifa::instance::LocationRef::default(),
    );
    (metrics.units_per_em > 0).then(|| f32::from(metrics.units_per_em))
}

/// Whether `bytes` parse as an sfnt font with a charmap —
/// the acceptance test for a downloaded web font (M3-69).
/// WOFF/WOFF2/EOT/SVG payloads fail here and the caller
/// tries the next `src` candidate.
#[must_use]
pub fn is_valid_font_bytes(bytes: &[u8]) -> bool {
    use skrifa::MetadataProvider;
    match skrifa::FontRef::new(bytes) {
        Ok(face) => face.charmap().has_map(),
        Err(_) => false,
    }
}

/// One downloaded `@font-face` face ready to register
/// (M3-69): the renderer's fetch result. `weight` is the
/// descriptor weight (400 = normal; `>= 600` is the bold
/// cut this engine's two-weight descriptor can ask for).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebFontFace {
    /// Family name as declared (matching normalises it).
    pub family: String,
    /// Descriptor `font-weight` (normal = 400).
    pub weight: u16,
    /// Descriptor `font-style: italic|oblique`.
    pub italic: bool,
    /// Font bytes (validated sfnt by the fetcher).
    pub bytes: Arc<[u8]>,
    /// Inclusive `unicode-range` codepoint ranges; empty
    /// covers every codepoint.
    pub unicode_ranges: Vec<(u32, u32)>,
}

#[derive(Debug, Clone)]
struct RegisteredFace {
    family_id: u32,
    weight: u16,
    italic: bool,
    bytes: Arc<[u8]>,
    unicode_ranges: Arc<[(u32, u32)]>,
}

#[derive(Debug, Default)]
struct WebFontRegistry {
    /// Normalised family name → interned id (1-based).
    by_name: HashMap<String, u32>,
    faces: Vec<RegisteredFace>,
    /// The faces as registered, for snapshot/restore.
    source: Vec<WebFontFace>,
}

fn web_font_registry() -> &'static Mutex<WebFontRegistry> {
    static REGISTRY: OnceLock<Mutex<WebFontRegistry>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(WebFontRegistry::default()))
}

/// Replace the page web-font registry with `faces`
/// (M3-69), returning the previous registry's faces so a
/// caller rolling back a navigation can restore them.
/// Faces whose bytes do not parse as a font with a
/// charmap are refused (logged) — a page can register
/// only faces it actually downloaded. Family ids are
/// interned from 1 in first-appearance order; registering
/// clears the shaped-width cache, whose entries were
/// measured under the previous registry.
pub fn set_page_web_fonts(faces: Vec<WebFontFace>) -> Vec<WebFontFace> {
    let mut registry = WebFontRegistry::default();
    let mut accepted: Vec<WebFontFace> = Vec::new();
    for face in faces {
        if !is_valid_font_bytes(&face.bytes) {
            log::warn!(
                "web font family {:?} refused: bytes do not parse as a font",
                face.family
            );
            continue;
        }
        let name = normalise_family_name(&face.family);
        if name.is_empty() {
            log::warn!("web font with an empty family name refused");
            continue;
        }
        let next_id = (registry.by_name.len() + 1) as u32;
        let family_id = *registry.by_name.entry(name).or_insert(next_id);
        registry.faces.push(RegisteredFace {
            family_id,
            weight: face.weight,
            italic: face.italic,
            bytes: Arc::clone(&face.bytes),
            unicode_ranges: Arc::from(face.unicode_ranges.as_slice()),
        });
        accepted.push(face);
    }
    registry.source = accepted;
    let previous = match web_font_registry().lock() {
        Ok(mut guard) => std::mem::replace(&mut *guard, registry).source,
        Err(poisoned) => {
            let mut guard = poisoned.into_inner();
            std::mem::replace(&mut *guard, registry).source
        }
    };
    if let Ok(mut cache) = width_cache().lock() {
        cache.clear();
    }
    previous
}

/// Empty the page web-font registry (M3-69): every family
/// resolves through the bundle again. [`set_page_web_fonts`]
/// with an empty list does the same and returns the
/// displaced faces.
pub fn clear_page_web_fonts() {
    let _ = set_page_web_fonts(Vec::new());
}

/// Snapshot of the current page registry's faces (M3-69),
/// for a caller that must restore them after a failed
/// navigation it rolls back itself (the renderer's
/// adopted-POST path): `set_page_web_fonts(page_web_fonts())`
/// re-installs exactly this registry.
#[must_use]
pub fn page_web_fonts() -> Vec<WebFontFace> {
    match web_font_registry().lock() {
        Ok(guard) => guard.source.clone(),
        Err(poisoned) => poisoned.into_inner().source.clone(),
    }
}

fn registry_family_id(normalised_name: &str) -> Option<u32> {
    web_font_registry()
        .lock()
        .ok()
        .and_then(|registry| registry.by_name.get(normalised_name).copied())
        .filter(|id| *id != 0)
}

/// Registered faces for `family_id`, best weight/style
/// match first (exact bold+italic, then bold, then
/// italic, then registration order).
fn registered_faces_for(family_id: u32, bold: bool, italic: bool) -> Vec<FaceRef> {
    let Ok(registry) = web_font_registry().lock() else {
        return Vec::new();
    };
    let mut mine: Vec<&RegisteredFace> = registry
        .faces
        .iter()
        .filter(|face| face.family_id == family_id)
        .collect();
    let score = |face: &&RegisteredFace| {
        let face_bold = face.weight >= 600;
        (usize::from(face_bold != bold) + usize::from(face.italic != italic),)
    };
    mine.sort_by_key(score);
    mine.iter()
        .map(|face| FaceRef::Web(Arc::clone(&face.bytes), Arc::clone(&face.unicode_ranges)))
        .collect()
}

/// One `src` candidate of an `@font-face` rule (M3-69):
/// a `url(...)` (with its optional `format(...)` hint) or
/// a `local(...)` name. The renderer tries candidates in
/// order until one downloads and parses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FontSrcCandidate {
    /// The `url(...)` reference, unquoted (relative URLs
    /// resolve against the owning stylesheet).
    pub url: Option<String>,
    /// The `local(...)` family name, if this candidate is
    /// a local reference. Local candidates are never
    /// honoured (ADR 0054): a page may supply font bytes
    /// only through the loader path, never by naming a
    /// file on the user's machine.
    pub local_name: Option<String>,
    /// The `format(...)` hint, lower-cased, if present.
    pub format: Option<String>,
}

/// One parsed `@font-face` block (M3-69): the descriptors
/// this engine acts on. Unknown descriptors
/// (`font-display`, variation settings, …) are ignored,
/// as their absence changes only presentation timing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FontFaceSource {
    /// `font-family` name (unquoted, whitespace-collapsed).
    pub family: String,
    /// `src` candidates in declaration order.
    pub srcs: Vec<FontSrcCandidate>,
    /// `font-weight` descriptor: a single weight, or the
    /// representative of a range (400 when the range spans
    /// it, else its low end; `bold` = 700, `normal` = 400).
    pub weight: u16,
    /// `font-style: italic|oblique`.
    pub italic: bool,
    /// `unicode-range` inclusive ranges; empty = all.
    pub unicode_ranges: Vec<(u32, u32)>,
}

/// Parse one `@font-face { … }` chunk (the renderer's
/// top-level rule splitter hands over whole chunks,
/// because the stylesheet parser cannot represent a
/// descriptor block as rules). Returns `None` when the
/// chunk is not a well-formed `@font-face` with a family
/// and at least one `src` candidate — the caller logs
/// and skips it like any unparseable rule.
#[must_use]
pub fn parse_font_face_block(css: &str) -> Option<FontFaceSource> {
    let mut rest = css.trim();
    // Leading comments/whitespace before the at-keyword.
    loop {
        rest = rest.trim_start();
        let Some(after_open) = rest.strip_prefix("/*") else {
            break;
        };
        let close = after_open.find("*/")?;
        rest = &after_open[close + 2..];
    }
    let after_keyword = rest.get("@font-face".len()..)?;
    if !after_keyword.starts_with(|c: char| c.is_whitespace() || c == '{') {
        return None;
    }
    let open = after_keyword.find('{')?;
    let body = after_keyword[open + 1..].trim_end().strip_suffix('}')?;
    let mut family: Option<String> = None;
    let mut srcs: Vec<FontSrcCandidate> = Vec::new();
    let mut weight: u16 = 400;
    let mut italic = false;
    let mut unicode_ranges: Vec<(u32, u32)> = Vec::new();
    for declaration in split_css_top_level(body, ';') {
        let Some((name, value)) = declaration.split_once(':') else {
            continue;
        };
        let value = value.trim();
        match name.trim().to_ascii_lowercase().as_str() {
            "font-family" => {
                let parsed = unquote_css_string(value);
                let collapsed = parsed.split_whitespace().collect::<Vec<_>>().join(" ");
                if !collapsed.is_empty() {
                    family = Some(collapsed);
                }
            }
            "src" => {
                for item in split_css_top_level(value, ',') {
                    if let Some(candidate) = parse_src_candidate(item.trim()) {
                        srcs.push(candidate);
                    }
                }
            }
            "font-weight" => weight = parse_face_weight(value),
            "font-style" => {
                italic = value.split_whitespace().next().is_some_and(|token| {
                    token.eq_ignore_ascii_case("italic") || token.eq_ignore_ascii_case("oblique")
                });
            }
            "unicode-range" => unicode_ranges = parse_unicode_ranges(value),
            _ => {}
        }
    }
    Some(FontFaceSource {
        family: family?,
        srcs,
        weight,
        italic,
        unicode_ranges,
    })
    .filter(|source| !source.srcs.is_empty())
}

/// Split `text` on `separator` outside strings and
/// parentheses (CSS declaration/item lists).
fn split_css_top_level(text: &str, separator: char) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut start = 0usize;
    for (idx, ch) in text.char_indices() {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => quote = Some(ch),
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            c if c == separator && depth == 0 => {
                parts.push(&text[start..idx]);
                start = idx + ch.len_utf8();
            }
            _ => {}
        }
    }
    parts.push(&text[start..]);
    parts
}

/// A CSS string's contents (quotes stripped, simple
/// backslash escapes resolved), or the trimmed input
/// when it is not a quoted string.
fn unquote_css_string(value: &str) -> String {
    let trimmed = value.trim();
    let Some(quote) = trimmed.chars().next().filter(|c| *c == '"' || *c == '\'') else {
        return trimmed.to_string();
    };
    let mut out = String::new();
    let mut escaped = false;
    for ch in trimmed[quote.len_utf8()..].chars() {
        if escaped {
            out.push(ch);
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else if ch == quote {
            break;
        } else {
            out.push(ch);
        }
    }
    out
}

fn parse_src_candidate(item: &str) -> Option<FontSrcCandidate> {
    let lower = item.to_ascii_lowercase();
    if lower.starts_with("url(") {
        let (url, after) = extract_parenthesised(item)?;
        let format = extract_format_hint(after);
        return Some(FontSrcCandidate {
            url: Some(url),
            local_name: None,
            format,
        });
    }
    if lower.starts_with("local(") {
        let (name, _) = extract_parenthesised(item)?;
        return Some(FontSrcCandidate {
            url: None,
            local_name: Some(name),
            format: None,
        });
    }
    None
}

/// Extract the first parenthesised argument in `item`:
/// returns the unquoted contents and the text after the
/// closing `)`.
fn extract_parenthesised(item: &str) -> Option<(String, &str)> {
    let start = item.find('(')? + 1;
    let bytes = item.as_bytes();
    let mut quote: Option<u8> = None;
    let mut escaped = false;
    let mut depth = 0i32;
    let mut end = None;
    for (idx, &byte) in bytes.iter().enumerate().skip(start) {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == q {
                quote = None;
            }
            continue;
        }
        match byte {
            b'"' | b'\'' => quote = Some(byte),
            b'(' => depth += 1,
            b')' if depth == 0 => {
                end = Some(idx);
                break;
            }
            b')' => depth -= 1,
            _ => {}
        }
    }
    let end = end?;
    Some((unquote_css_string(&item[start..end]), &item[end + 1..]))
}

fn extract_format_hint(after: &str) -> Option<String> {
    let lower = after.to_ascii_lowercase();
    let at = lower.find("format(")?;
    let item = &after[at..];
    let (format, _) = extract_parenthesised(item)?;
    Some(format.trim().to_ascii_lowercase())
}

fn parse_face_weight(value: &str) -> u16 {
    let tokens: Vec<&str> = value.split_whitespace().collect();
    let numeric = |token: &str| token.parse::<f64>().ok();
    match tokens.as_slice() {
        ["bold", ..] => 700,
        ["normal", ..] => 400,
        [first, second, ..] => {
            // A range (`100 900`): this engine serves one
            // static cut per face, so register the range's
            // representative (400 when spanned, else low).
            match (numeric(first), numeric(second)) {
                (Some(lo), Some(hi)) => {
                    if lo <= 400.0 && 400.0 <= hi {
                        400
                    } else {
                        lo.clamp(1.0, 1000.0) as u16
                    }
                }
                (Some(lo), None) => lo.clamp(1.0, 1000.0) as u16,
                _ => 400,
            }
        }
        [only] => numeric(only).map_or(400, |n| n.clamp(1.0, 1000.0) as u16),
        [] => 400,
    }
}

/// Parse a `unicode-range` value into inclusive ranges:
/// `U+XXXX` singles, `U+XXXX-YYYY` ranges and `U+XX??`
/// wildcards (each `?` spans a hex digit). Invalid items
/// are dropped; when nothing survives the face covers
/// everything, as an invalid descriptor is ignored.
fn parse_unicode_ranges(value: &str) -> Vec<(u32, u32)> {
    let mut ranges = Vec::new();
    for item in value.split(',') {
        let item = item.trim();
        let Some(hex) = item.strip_prefix("U+").or_else(|| item.strip_prefix("u+")) else {
            continue;
        };
        if let Some((lo, hi)) = hex.split_once('-') {
            if let (Ok(lo), Ok(hi)) = (
                u32::from_str_radix(lo.trim(), 16),
                u32::from_str_radix(hi.trim(), 16),
            ) {
                if lo <= hi && hi <= 0x10_FFFF {
                    ranges.push((lo, hi));
                }
            }
            continue;
        }
        if hex.contains('?') {
            let digits = hex.trim_end_matches('?');
            let wildcards = hex.len() - digits.len();
            if wildcards > 6 || digits.len() + wildcards > 6 {
                continue;
            }
            let prefix = if digits.is_empty() {
                0
            } else {
                match u32::from_str_radix(digits, 16) {
                    Ok(prefix) => prefix,
                    Err(_) => continue,
                }
            };
            let lo = prefix << (4 * wildcards);
            let hi = lo + (1u32 << (4 * wildcards)) - 1;
            if hi <= 0x10_FFFF {
                ranges.push((lo, hi));
            }
            continue;
        }
        if let Ok(point) = u32::from_str_radix(hex.trim(), 16) {
            if point <= 0x10_FFFF {
                ranges.push((point, point));
            }
        }
    }
    ranges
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
    if font.webfont_id != 0 {
        if let Some(face) = registered_faces_for(font.webfont_id, font.bold, font.italic)
            .into_iter()
            .next()
        {
            return web_face_extents_em(face.as_slice());
        }
    }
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

/// (ascent, descent) in ems of a web face, cached by the
/// bytes' identity (bounded; cleared wholesale when full).
fn web_face_extents_em(bytes: &[u8]) -> (f32, f32) {
    use skrifa::MetadataProvider;
    type ExtentsCache = HashMap<(usize, usize), (f32, f32)>;
    fn cache() -> &'static Mutex<ExtentsCache> {
        static CACHE: OnceLock<Mutex<ExtentsCache>> = OnceLock::new();
        CACHE.get_or_init(|| Mutex::new(HashMap::new()))
    }
    let key = (bytes.as_ptr() as usize, bytes.len());
    if let Ok(guard) = cache().lock() {
        if let Some(hit) = guard.get(&key) {
            return *hit;
        }
    }
    let computed = match skrifa::FontRef::new(bytes) {
        Ok(face) => {
            let metrics = face.metrics(
                skrifa::instance::Size::new(UNITS_PER_EM),
                skrifa::instance::LocationRef::default(),
            );
            if metrics.units_per_em > 0 {
                (
                    metrics.ascent / f32::from(metrics.units_per_em),
                    metrics.descent.abs() / f32::from(metrics.units_per_em),
                )
            } else {
                (0.8, 0.2)
            }
        }
        Err(_) => (0.8, 0.2),
    };
    if let Ok(mut guard) = cache().lock() {
        if guard.len() >= 256 {
            guard.clear();
        }
        guard.insert(key, computed);
    }
    computed
}

/// Shaped width of `text` in ems under `font`, shaping
/// with the same fallback faces the rasteriser draws:
/// each glyph's advance is divided by its own face's
/// units-per-em (M3-69: web faces need not share the
/// bundle's 1000). Results are cached per (font, text):
/// layout re-measures the same words across intrinsic
/// and real passes. The cache is keyed by face first so a
/// hit borrows the text instead of allocating a copy of
/// it as a lookup key (M3-86: every measured word pays
/// the lookup).
#[must_use]
pub fn shaped_width_em(text: &str, font: TextFont) -> f32 {
    if text.is_empty() {
        return 0.0;
    }
    let face_key = (font.face_index(), font.webfont_id);
    if let Some(width) = width_cache().lock().ok().and_then(|cache| {
        cache
            .get(&face_key)
            .and_then(|by_text| by_text.get(text))
            .copied()
    }) {
        return width;
    }
    let faces = font.fallback_faces();
    let upems: Vec<f32> = faces.iter().map(FaceRef::units_per_em).collect();
    let shape_faces: Vec<crate::text::ShapeFace<'_>> =
        faces.iter().map(FaceRef::shape_face).collect();
    let glyphs = crate::text::shape_with_faces(text, &shape_faces, 0);
    let width = glyphs
        .iter()
        .map(|glyph| {
            let upem = upems.get(glyph.font_index).copied().unwrap_or(UNITS_PER_EM);
            glyph.advance_x as f32 / upem
        })
        .sum();
    if let Ok(mut cache) = width_cache().lock() {
        let by_text = cache.entry(face_key).or_default();
        if by_text.len() >= 16384 {
            by_text.clear();
        }
        by_text.insert(text.to_string(), width);
    }
    width
}

/// Shaped-width cache, keyed by (bundled face index, web
/// family id) then text.
type ShapedWidthCache = HashMap<(usize, u32), HashMap<String, f32>>;

fn width_cache() -> &'static Mutex<ShapedWidthCache> {
    static CACHE: OnceLock<Mutex<ShapedWidthCache>> = OnceLock::new();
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
                    ..TextFont::default()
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
            ..TextFont::default()
        };
        let faces = font.fallback_faces();
        // Duplicated mono oblique aliases are dropped, so
        // the twelve index slots yield the ten distinct
        // embedded files (M3-69 FaceRef dedup).
        assert_eq!(faces.len(), 10);
        assert_eq!(faces[0].as_slice(), MONO_BOLD);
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
                ..TextFont::default()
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

    #[test]
    fn font_face_block_parses_descriptors() {
        let source = parse_font_face_block(
            "@font-face { font-family: 'My Web Font'; \
             src: url(fonts/my.woff2) format('woff2'), \
             url(\"fonts/my.ttf\") format(\"truetype\"), local('My Web Font'); \
             font-weight: 700; font-style: italic; \
             unicode-range: U+0041, U+00C0-00FF, U+4F6?; font-display: swap; }",
        )
        .expect("well-formed block parses");
        assert_eq!(source.family, "My Web Font");
        assert_eq!(source.srcs.len(), 3);
        assert_eq!(source.srcs[0].url.as_deref(), Some("fonts/my.woff2"));
        assert_eq!(source.srcs[0].format.as_deref(), Some("woff2"));
        assert_eq!(source.srcs[1].url.as_deref(), Some("fonts/my.ttf"));
        assert_eq!(source.srcs[1].format.as_deref(), Some("truetype"));
        assert_eq!(source.srcs[2].local_name.as_deref(), Some("My Web Font"));
        assert_eq!(source.weight, 700);
        assert!(source.italic);
        assert_eq!(
            source.unicode_ranges,
            vec![(0x41, 0x41), (0xC0, 0xFF), (0x4F60, 0x4F6F)]
        );
        // Malformed blocks refuse (the caller skips them):
        // no src, no family, not a font-face at all.
        assert!(parse_font_face_block("@font-face { font-family: X; }").is_none());
        assert!(parse_font_face_block("@font-face { src: url(a.ttf); }").is_none());
        assert!(parse_font_face_block("div { color: red; }").is_none());
        assert!(parse_font_face_block("@font-face { font-family: X; src: url(a.ttf);").is_none());
        // A weight range registers its representative.
        let ranged = parse_font_face_block(
            "@font-face { font-family: Var; src: url(v.ttf); font-weight: 100 900; }",
        )
        .expect("range parses");
        assert_eq!(ranged.weight, 400);
    }

    #[test]
    fn web_font_registry_resolves_measures_and_clears() {
        // One sequential test owns the global registry:
        // parallel registry tests would race each other.
        clear_page_web_fonts();
        let serif_bytes: Arc<[u8]> = Arc::from(SERIF);
        let previous = set_page_web_fonts(vec![WebFontFace {
            family: "Registry Test Face".to_string(),
            weight: 400,
            italic: false,
            bytes: Arc::clone(&serif_bytes),
            unicode_ranges: Vec::new(),
        }]);
        assert!(previous.is_empty(), "first registration displaces nothing");
        // Invalid bytes are refused at the registry gate.
        assert!(!is_valid_font_bytes(b"not a font"));
        let displaced = set_page_web_fonts(vec![
            WebFontFace {
                family: "registry test face".to_string(),
                weight: 400,
                italic: false,
                bytes: Arc::clone(&serif_bytes),
                unicode_ranges: Vec::new(),
            },
            WebFontFace {
                family: "Broken".to_string(),
                weight: 400,
                italic: false,
                bytes: Arc::from(&b"garbage"[..]),
                unicode_ranges: Vec::new(),
            },
        ]);
        assert_eq!(displaced.len(), 1, "prior registry returns for restore");
        let broken = TextFont::from_values(Some(&Value::String("Broken".to_string())), None, None);
        assert_eq!(broken.webfont_id, 0, "refused faces never resolve");

        let resolved = TextFont::from_values(
            Some(&Value::List(vec![
                Value::String("\"Registry Test Face\"".to_string()),
                Value::Keyword("sans-serif".to_string()),
            ])),
            None,
            None,
        );
        assert_ne!(
            resolved.webfont_id, 0,
            "registered family resolves: {resolved:?}"
        );
        assert_eq!(
            resolved.family,
            GenericFamily::Sans,
            "generic fallback kept"
        );
        // The web face (Noto Serif bytes) shapes first:
        // width and extents match the serif face measured
        // directly, not the sans bundle default.
        let faces = resolved.fallback_faces();
        assert_eq!(faces[0].as_slice(), SERIF);
        let serif_font = TextFont {
            family: GenericFamily::Serif,
            ..TextFont::default()
        };
        assert_eq!(
            shaped_width_em("Hamburgefonstiv", resolved),
            shaped_width_em("Hamburgefonstiv", serif_font),
        );
        assert_eq!(ascent_descent_em(resolved), ascent_descent_em(serif_font),);
        // List order rules: a generic named first wins
        // over a later web family.
        let generic_first = TextFont::from_values(
            Some(&Value::List(vec![
                Value::Keyword("serif".to_string()),
                Value::String("Registry Test Face".to_string()),
            ])),
            None,
            None,
        );
        assert_eq!(generic_first.webfont_id, 0);
        assert_eq!(generic_first.family, GenericFamily::Serif);

        clear_page_web_fonts();
        let after_clear = TextFont::from_values(
            Some(&Value::String("Registry Test Face".to_string())),
            None,
            None,
        );
        assert_eq!(
            after_clear.webfont_id, 0,
            "cleared registry resolves nothing"
        );
        // Restoring the snapshot re-registers (rollback path).
        let _ = set_page_web_fonts(displaced);
        let restored = TextFont::from_values(
            Some(&Value::String("Registry Test Face".to_string())),
            None,
            None,
        );
        assert_ne!(restored.webfont_id, 0);
        assert_eq!(page_web_fonts().len(), 1, "snapshot names the live faces");
        clear_page_web_fonts();
    }
}
