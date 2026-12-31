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
//! renderer downloaded for one page register in a
//! per-session [`WebFontRegistry`] the renderer holds;
//! [`TextFont::from_values`] resolves a `font-family` list
//! naming a registered family to that face (the generic
//! family remains the fallback when the web face lacks a
//! character), and measurement and drawing shape over the
//! web faces before the bundle. A renderer process serves
//! several tabs of one site, so the registry is per tab
//! session — never process-global: one tab's navigation
//! cannot replace another tab's faces (the same-site
//! isolation the multi-tab `run` loop needs).
//!
//! Script fallback beyond the bundle (M3-129, ADR 0056):
//! [`TextFont::fallback_faces`] appends the bundled Arabic,
//! Devanagari and CJK faces after the family faces, so text
//! in scripts the original subset did not cover draws real
//! glyphs while a page's covering `@font-face` still wins
//! (web faces come first).

pub use crate::woff::{decode_font_bytes, FontDecodeError, MAX_DECODED_FONT_BYTES};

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
    /// `@font-face` family from the page's registry was
    /// named first in the `font-family` list. Ids are
    /// assigned by the session registry in registration
    /// order and are meaningless across registries; a stale
    /// id simply misses and the generic family applies.
    pub webfont_id: u32,
    /// The session registry this descriptor resolved
    /// against (M3-69 review fix): a renderer process serves
    /// several same-site tabs, each with its own registry,
    /// so a descriptor carries its session key and face
    /// lookups go to that session's registry — never a
    /// process-wide one another tab's navigation replaced.
    /// `0` means no session (the bundled faces only).
    pub webfont_session: u64,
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

// Script fallback faces (M3-129, ADR 0056): full regular Noto
// cuts for scripts the original subset never covered. Appended
// after the family faces in [`TextFont::fallback_faces`].
const SCRIPT_ARABIC: &[u8] = include_bytes!("../assets/fonts/NotoSansArabic.ttf");
const SCRIPT_DEVANAGARI: &[u8] = include_bytes!("../assets/fonts/NotoSansDevanagari.ttf");
const SCRIPT_CJK: &[u8] = include_bytes!("../assets/fonts/NotoSansJP.ttf");
const SCRIPT_FALLBACK_FACES: [&[u8]; 3] = [SCRIPT_ARABIC, SCRIPT_DEVANAGARI, SCRIPT_CJK];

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
    /// family, then the bundled script fallback faces
    /// (M3-129; Arabic, Devanagari, CJK) for characters no
    /// earlier face covers. Since web faces precede the
    /// bundled faces, a covering `@font-face` still wins.
    #[must_use]
    pub fn fallback_faces(self) -> Vec<FaceRef> {
        let mut out: Vec<FaceRef> = Vec::new();
        if self.webfont_id != 0 && self.webfont_session != 0 {
            for face in registered_faces_for(
                self.webfont_session,
                self.webfont_id,
                self.bold,
                self.italic,
            ) {
                push_unique(&mut out, face);
            }
        }
        for idx in self.bundled_fallback_indices() {
            push_unique(&mut out, FaceRef::Bundled(FACES[idx]));
        }
        for bytes in SCRIPT_FALLBACK_FACES {
            push_unique(&mut out, FaceRef::Bundled(bytes));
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
    /// generic in the list as its fallback family. Web
    /// families resolve only against the ambient session
    /// (see [`begin_web_font_session`] /
    /// [`end_web_font_session`]): the renderer activates
    /// one tab's registry around layout and paint, and
    /// resolves the others against an empty one.
    #[must_use]
    pub fn from_values(
        family: Option<&Value>,
        weight: Option<&Value>,
        style: Option<&Value>,
    ) -> Self {
        Self::from_values_in_session(family, weight, style, current_web_font_session())
    }

    /// [`TextFont::from_values`] against one session's
    /// registry: the winning web family carries that
    /// session's key, so the descriptor keeps naming its
    /// own page's faces after another tab activates its
    /// registry (M3-69 review fix).
    #[must_use]
    pub fn from_values_in_session(
        family: Option<&Value>,
        weight: Option<&Value>,
        style: Option<&Value>,
        session: u64,
    ) -> Self {
        let bold = weight.is_some_and(is_bold_weight);
        let italic = style.is_some_and(is_italic_style);
        let (generic, webfont_id) = family
            .map(|value| resolve_family(value, session))
            .unwrap_or((GenericFamily::Sans, 0));
        Self {
            family: generic,
            bold,
            italic,
            webfont_id,
            webfont_session: if webfont_id != 0 { session } else { 0 },
        }
    }
}

/// Resolve a `font-family` value to `(generic, webfont_id)`
/// against `session`'s registry (see
/// [`TextFont::from_values_in_session`]).
fn resolve_family(value: &Value, session: u64) -> (GenericFamily, u32) {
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
            if let Some(id) = registry_family_id(session, &joined) {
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

    /// (ascent, descent) in ems of this face from its scaled
    /// metrics (review fix): paint bounds and the rasteriser
    /// baseline use the extents of the face that actually
    /// shaped the run, not `faces[0]` — a `unicode-range`
    /// gate can skip the first registered face entirely.
    /// Web faces go through the extent cache (cleared on
    /// every registration/removal); bundled faces read the
    /// static table.
    #[must_use]
    pub fn extents_em(&self) -> (f32, f32) {
        match self {
            FaceRef::Bundled(bytes) => bundled_extents_em(bytes),
            FaceRef::Web(bytes, _) => web_face_extents_em(bytes),
        }
    }

    /// Stable identity of this face for caches keyed by face
    /// (review fix): bundled faces by table index, web
    /// faces by their shared allocation + length. A freed
    /// allocation's address can be reused by a different
    /// font of the same length, so raw pointers alone never
    /// key a cache across navigations.
    #[must_use]
    pub fn cache_key(&self) -> (usize, usize) {
        match self {
            FaceRef::Bundled(bytes) => {
                let index = bundled_face_index(bytes).unwrap_or(usize::MAX);
                (index, bytes.len())
            }
            FaceRef::Web(bytes, _) => (Arc::as_ptr(bytes) as *const u8 as usize, bytes.len()),
        }
    }
}

fn bundled_face_index(bytes: &[u8]) -> Option<usize> {
    if let Some(index) = FACES.iter().position(|face| std::ptr::eq(*face, bytes)) {
        return Some(index);
    }
    SCRIPT_FALLBACK_FACES
        .iter()
        .position(|face| std::ptr::eq(*face, bytes))
        .map(|index| FACES.len() + index)
}

fn push_unique(out: &mut Vec<FaceRef>, face: FaceRef) {
    let key = face.cache_key();
    if !out.iter().any(|existing| existing.cache_key() == key) {
        out.push(face);
    }
}

/// One layer of a COLRv0 colour glyph with its resolved CPAL
/// colour (M3-130, ADR 0058): layers paint in record order at
/// the glyph's baseline and pen origin, composited over one
/// another.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ColorLayer {
    /// Outline glyph id of the layer in the same face.
    pub glyph_id: u32,
    /// Straight RGBA colour from the font's default (palette 0).
    pub color: [u8; 4],
}

/// Resolve the COLRv0 layered-outline colour glyph for
/// `glyph_id` in `bytes` against its CPAL palette 0 (M3-130,
/// ADR 0058). Returns `None` when the bytes do not parse, the
/// face has no COLRv0 records for the glyph, or its CPAL
/// palette is missing or inconsistent — the caller then keeps
/// the single-colour outline path (fail closed). COLRv1 paint
/// graphs, embedded bitmap strikes (`CBDT`/`CBLC`, `sbix`) and
/// OpenType-SVG tables are the remaining colour-format gap
/// owned by M4-13.
#[must_use]
pub fn color_layers(bytes: &[u8], glyph_id: u32) -> Option<Vec<ColorLayer>> {
    use skrifa::raw::TableProvider;
    let font = skrifa::FontRef::new(bytes).ok()?;
    let colr = font.colr().ok()?;
    let cpal = font.cpal().ok()?;
    let range = colr.v0_base_glyph(skrifa::GlyphId::new(glyph_id)).ok()??;
    if range.is_empty() {
        return None;
    }
    let palette_start = usize::from(cpal.color_record_indices().first()?.get());
    let entries = usize::from(cpal.num_palette_entries());
    let records = cpal.color_records_array()?.ok()?;
    let palette = records.get(palette_start..palette_start.checked_add(entries)?)?;
    let mut layers = Vec::with_capacity(range.len());
    for index in range {
        let (layer_glyph, palette_index) = colr.v0_layer(index).ok()?;
        let color = palette.get(usize::from(palette_index))?;
        layers.push(ColorLayer {
            glyph_id: layer_glyph.to_u32(),
            color: [color.red(), color.green(), color.blue(), color.alpha()],
        });
    }
    Some(layers)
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
/// the acceptance test for a downloaded web font.
pub(crate) fn validate_sfnt_face(bytes: &[u8]) -> Result<(), ()> {
    use skrifa::MetadataProvider;
    match skrifa::FontRef::new(bytes) {
        Ok(face) if face.charmap().has_map() => Ok(()),
        _ => Err(()),
    }
}

/// Whether `bytes` are a usable web font (M3-128): raw sfnt
/// faces and WOFF 1.0/WOFF 2.0 containers decoded to an sfnt
/// face with a charmap. Malformed, truncated, oversized or
/// unsupported-transform payloads fail here and the caller
/// tries the next `src` candidate.
#[must_use]
pub fn is_valid_font_bytes(bytes: &[u8]) -> bool {
    decode_font_bytes(bytes).is_ok()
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
    /// Font bytes as supplied (sfnt, WOFF or WOFF2; WOFF
    /// containers are decoded to sfnt at registration).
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

impl WebFontRegistry {
    /// Build a registry from `faces`: faces whose bytes do
    /// not parse as a font with a charmap are refused
    /// (logged) — a page can register only faces it
    /// actually downloaded. Family ids are interned from 1
    /// in first-appearance order.
    fn from_faces(faces: Vec<WebFontFace>) -> Self {
        let mut registry = WebFontRegistry::default();
        let mut accepted: Vec<WebFontFace> = Vec::new();
        for face in faces {
            let decoded = match decode_font_bytes(&face.bytes) {
                Ok(decoded) => decoded,
                Err(err) => {
                    log::warn!("web font family {:?} refused: {err}", face.family);
                    continue;
                }
            };
            let bytes: Arc<[u8]> = match decoded {
                std::borrow::Cow::Borrowed(_) => Arc::clone(&face.bytes),
                std::borrow::Cow::Owned(bytes) => Arc::from(bytes.into_boxed_slice()),
            };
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
                bytes,
                unicode_ranges: Arc::from(face.unicode_ranges.as_slice()),
            });
            accepted.push(face);
        }
        registry.source = accepted;
        registry
    }

    /// Registered faces for `family_id`, best weight/style
    /// match first (exact bold+italic, then bold, then
    /// italic, then registration order).
    fn faces_for_family(&self, family_id: u32, bold: bool, italic: bool) -> Vec<FaceRef> {
        let mut mine: Vec<&RegisteredFace> = self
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
}

/// Per-session web-font registries: a renderer process
/// holds one registry per tab session, keyed by a fresh
/// session id, so navigating one same-site tab cannot
/// replace another tab's faces. The renderer's `run` loop
/// drives one session at a time per message; activation
/// (`begin_web_font_session` / `end_web_font_session`)
/// points this thread's style resolution at that tab's
/// registry around its layout, paint and rasterisation,
/// while descriptors resolved under a session keep naming
/// it after another tab activates. The map lives for the
/// process; keys are never reused.
fn web_font_registries() -> &'static Mutex<HashMap<u64, WebFontRegistry>> {
    static REGISTRIES: OnceLock<Mutex<HashMap<u64, WebFontRegistry>>> = OnceLock::new();
    REGISTRIES.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Next fresh session key (never 0, never reused).
fn next_web_font_session_key() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

thread_local! {
    /// The session whose registry `TextFont::from_values`
    /// resolves against on this thread.
    static AMBIENT_WEB_FONT_SESSION: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// The session currently active on this thread (`0` when
/// none — the bundled faces only).
#[must_use]
pub fn current_web_font_session() -> u64 {
    AMBIENT_WEB_FONT_SESSION.with(|cell| cell.get())
}

/// Activate `session`'s registry on this thread for
/// layout/paint/style resolution. Returns the previously
/// active session; hand it to `end_web_font_session` to
/// restore. The renderer activates the tab being served
/// around each navigation, repaint and caret computation,
/// and restores the previous activation afterwards.
pub fn begin_web_font_session(session: u64) -> u64 {
    AMBIENT_WEB_FONT_SESSION.with(|cell| cell.replace(session))
}

/// Restore the activation `begin_web_font_session`
/// displaced.
pub fn end_web_font_session(previous: u64) {
    AMBIENT_WEB_FONT_SESSION.with(|cell| cell.set(previous));
}

/// A fresh per-session web-font registry handle: the
/// renderer creates one per tab session (in
/// `make_session`) and stores it there, so each tab's
/// faces live with the tab. Registering into a session
/// replaces only that session's faces and clears the
/// shared measurement/extents caches (whose entries were
/// measured under other registries).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct WebFontRegistryHandle(pub u64);

impl WebFontRegistryHandle {
    /// A fresh handle no registry backs yet: resolves
    /// nothing until `set_page_web_fonts` runs.
    #[must_use]
    pub fn new() -> Self {
        Self(next_web_font_session_key())
    }

    /// This handle's session key.
    #[must_use]
    pub fn session(self) -> u64 {
        self.0
    }

    /// Replace this session's registry with `faces`,
    /// returning the previous registry's faces so a caller
    /// rolling back a navigation can restore them. Faces
    /// whose bytes do not parse as a font with a charmap
    /// are refused (logged) — a page can register only
    /// faces it actually downloaded. Registration clears
    /// the shaped-width and web-face extents caches, whose
    /// entries were measured under the previous registries.
    pub fn set_page_web_fonts(self, faces: Vec<WebFontFace>) -> Vec<WebFontFace> {
        let registry = WebFontRegistry::from_faces(faces);
        let previous = match web_font_registries().lock() {
            Ok(mut guard) => guard
                .insert(self.0, registry)
                .map(|old| old.source)
                .unwrap_or_default(),
            Err(poisoned) => poisoned
                .into_inner()
                .insert(self.0, registry)
                .map(|old| old.source)
                .unwrap_or_default(),
        };
        clear_font_caches();
        previous
    }

    /// Empty this session's registry: every family
    /// resolves through the bundle again for this tab.
    pub fn clear_page_web_fonts(self) {
        let _ = self.set_page_web_fonts(Vec::new());
    }

    /// Snapshot of this session's faces, for a caller that
    /// must restore them after rolling back a failed
    /// navigation: `set_page_web_fonts(page_web_fonts())`
    /// re-installs exactly this registry.
    #[must_use]
    pub fn page_web_fonts(self) -> Vec<WebFontFace> {
        let snapshot = |guard: &HashMap<u64, WebFontRegistry>| {
            guard
                .get(&self.0)
                .map(|registry| registry.source.clone())
                .unwrap_or_default()
        };
        match web_font_registries().lock() {
            Ok(guard) => snapshot(&guard),
            Err(poisoned) => snapshot(&poisoned.into_inner()),
        }
    }

    /// Registered faces for `family_id` in this session,
    /// best weight/style match first. A face is returned
    /// even when its `unicode-range` excludes a run's
    /// characters — gating happens during shaping; callers
    /// needing extents for a specific run shape first (see
    /// `FaceRef::extents_em`).
    fn faces_for(self, family_id: u32, bold: bool, italic: bool) -> Vec<FaceRef> {
        let collect = |guard: &HashMap<u64, WebFontRegistry>| {
            guard
                .get(&self.0)
                .map(|registry| registry.faces_for_family(family_id, bold, italic))
                .unwrap_or_default()
        };
        match web_font_registries().lock() {
            Ok(guard) => collect(&guard),
            Err(_) => Vec::new(),
        }
    }
}

impl Default for WebFontRegistryHandle {
    fn default() -> Self {
        Self::new()
    }
}

/// Drop this session's registry from the shared map: the
/// renderer removes a tab's entry when its session ends,
/// so the map does not grow for the life of the process.
/// Descriptors still naming the session then miss and
/// fall back to the bundle.
pub fn remove_web_font_session(session: u64) {
    if session != 0 {
        if let Ok(mut guard) = web_font_registries().lock() {
            guard.remove(&session);
        }
    }
    clear_font_caches();
}

/// Clear the shaped-width and web-face extents caches: both
/// were measured under some registry, and a registration
/// or removal must make every earlier measurement miss.
fn clear_font_caches() {
    if let Ok(mut cache) = width_cache().lock() {
        cache.clear();
    }
    if let Ok(mut cache) = web_face_extents_cache().lock() {
        cache.clear();
    }
}

fn registry_family_id(session: u64, normalised_name: &str) -> Option<u32> {
    if session == 0 {
        return None;
    }
    web_font_registries()
        .lock()
        .ok()
        .and_then(|registries| {
            registries
                .get(&session)
                .and_then(|registry| registry.by_name.get(normalised_name).copied())
        })
        .filter(|id| *id != 0)
}

fn registered_faces_for(session: u64, family_id: u32, bold: bool, italic: bool) -> Vec<FaceRef> {
    WebFontRegistryHandle(session).faces_for(family_id, bold, italic)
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
///
/// For a web-font descriptor this is the best-matching
/// registered face's extents in the descriptor's own
/// session (review fix): a run whose characters the
/// `unicode-range` gate excludes never shapes with that
/// face, so bounds/baseline callers with the run's text in
/// hand must use [`ascent_descent_for_run_em`] instead.
#[must_use]
pub fn ascent_descent_em(font: TextFont) -> (f32, f32) {
    if font.webfont_id != 0 && font.webfont_session != 0 {
        if let Some(face) = registered_faces_for(
            font.webfont_session,
            font.webfont_id,
            font.bold,
            font.italic,
        )
        .into_iter()
        .next()
        {
            return face.extents_em();
        }
    }
    bundled_extents_for_index(font.face_index())
}

/// (ascent, descent) in ems for `text` shaped under `font`
/// (review fix): the maximum extents over the faces that
/// actually shaped the run's glyphs (`unicode-range`-gated
/// faces that shaped nothing contribute nothing), falling
/// back to [`ascent_descent_em`] for the descriptor when the
/// run shapes no glyphs. Paint bounds and the rasteriser
/// baseline go through here so a gated face's metrics can
/// never misplace text its gate excluded.
#[must_use]
pub fn ascent_descent_for_run_em(text: &str, font: TextFont) -> (f32, f32) {
    if text.is_empty() {
        return ascent_descent_em(font);
    }
    let faces = font.fallback_faces();
    let shape_faces: Vec<crate::text::ShapeFace<'_>> =
        faces.iter().map(FaceRef::shape_face).collect();
    let glyphs = crate::text::shape_with_faces(text, &shape_faces, 0);
    let mut used: Vec<usize> = Vec::new();
    for glyph in &glyphs {
        if !used.contains(&glyph.font_index) {
            used.push(glyph.font_index);
        }
    }
    if used.is_empty() {
        return ascent_descent_em(font);
    }
    let mut ascent = 0.0f32;
    let mut descent = 0.0f32;
    for index in used {
        let face = &faces[index.min(faces.len().saturating_sub(1))];
        let (a, d) = face.extents_em();
        ascent = ascent.max(a);
        descent = descent.max(d);
    }
    if ascent > 0.0 || descent > 0.0 {
        (ascent, descent)
    } else {
        ascent_descent_em(font)
    }
}

fn bundled_extents_for_index(face_index: usize) -> (f32, f32) {
    bundled_extents_table()[face_index.min(FACES.len() - 1)]
}

fn bundled_extents_em(bytes: &[u8]) -> (f32, f32) {
    match bundled_face_index(bytes) {
        Some(index) => bundled_extents_table()[index],
        None => (0.8, 0.2),
    }
}

const BUNDLED_FACE_COUNT: usize = FACES.len() + SCRIPT_FALLBACK_FACES.len();

fn bundled_extents_table() -> &'static [(f32, f32); BUNDLED_FACE_COUNT] {
    use skrifa::MetadataProvider;
    static EXTENTS: OnceLock<[(f32, f32); BUNDLED_FACE_COUNT]> = OnceLock::new();
    EXTENTS.get_or_init(|| {
        let mut out = [(0.8f32, 0.2f32); BUNDLED_FACE_COUNT];
        for (idx, bytes) in FACES.iter().chain(SCRIPT_FALLBACK_FACES.iter()).enumerate() {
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
    })
}

/// (ascent, descent) in ems of a web face, cached by the
/// face's identity (bounded; cleared wholesale when full,
/// and on every registration/removal — a freed buffer's
/// address reused by a different font of the same length
/// must never inherit the old extents).
fn web_face_extents_em(bytes: &[u8]) -> (f32, f32) {
    use skrifa::MetadataProvider;
    let key = (bytes.as_ptr() as usize, bytes.len());
    if let Ok(guard) = web_face_extents_cache().lock() {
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
    if let Ok(mut guard) = web_face_extents_cache().lock() {
        if guard.len() >= 256 {
            guard.clear();
        }
        guard.insert(key, computed);
    }
    computed
}

/// Web-face extents cache, keyed by (buffer address,
/// length). Cleared by `clear_font_caches` on every
/// registry registration/removal.
type WebFaceExtentsCache = HashMap<(usize, usize), (f32, f32)>;

fn web_face_extents_cache() -> &'static Mutex<WebFaceExtentsCache> {
    static CACHE: OnceLock<Mutex<WebFaceExtentsCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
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
    let face_key = (font.face_index(), font.webfont_id, font.webfont_session);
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
/// family id, session) then text.
type ShapedWidthCache = HashMap<(usize, u32, u64), HashMap<String, f32>>;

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
        for (idx, bytes) in FACES.iter().chain(SCRIPT_FALLBACK_FACES.iter()).enumerate() {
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
        // embedded files (M3-69 FaceRef dedup), followed by
        // the three script fallback faces (M3-129).
        assert_eq!(faces.len(), 13);
        assert_eq!(faces[0].as_slice(), MONO_BOLD);
        assert_eq!(faces[10].as_slice(), SCRIPT_ARABIC);
        assert_eq!(faces[11].as_slice(), SCRIPT_DEVANAGARI);
        assert_eq!(faces[12].as_slice(), SCRIPT_CJK);
    }

    #[test]
    fn script_fallback_faces_cover_uncovered_scripts() {
        let font = TextFont::default();
        let faces = font.fallback_faces();
        let shape_faces: Vec<crate::text::ShapeFace<'_>> =
            faces.iter().map(FaceRef::shape_face).collect();
        for (text, expected_face) in [("م", 10), ("क", 11), ("你", 12)] {
            let glyphs = crate::text::shape_with_faces(text, &shape_faces, 0);
            assert_eq!(glyphs.len(), 1, "{text:?}");
            assert_eq!(glyphs[0].font_index, expected_face, "{text:?}");
            assert_ne!(glyphs[0].glyph_id, 0, "{text:?} must map to a real glyph");
            assert!(
                shaped_width_em(text, font) > 0.0,
                "{text:?} must measure with its fallback face"
            );
        }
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
        // One handle owns this registry; activation is
        // per-thread, so the test activates it for its
        // resolutions and restores the previous activation.
        let handle = WebFontRegistryHandle::new();
        let previous_activation = begin_web_font_session(handle.session());
        let serif_bytes: Arc<[u8]> = Arc::from(SERIF);
        let previous = handle.set_page_web_fonts(vec![WebFontFace {
            family: "Registry Test Face".to_string(),
            weight: 400,
            italic: false,
            bytes: Arc::clone(&serif_bytes),
            unicode_ranges: Vec::new(),
        }]);
        assert!(previous.is_empty(), "first registration displaces nothing");
        // Invalid bytes are refused at the registry gate.
        assert!(!is_valid_font_bytes(b"not a font"));
        let displaced = handle.set_page_web_fonts(vec![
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
        assert_eq!(resolved.webfont_session, handle.session());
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

        handle.clear_page_web_fonts();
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
        let _ = handle.set_page_web_fonts(displaced);
        let restored = TextFont::from_values(
            Some(&Value::String("Registry Test Face".to_string())),
            None,
            None,
        );
        assert_ne!(restored.webfont_id, 0);
        assert_eq!(
            handle.page_web_fonts().len(),
            1,
            "snapshot names the live faces"
        );
        handle.clear_page_web_fonts();
        end_web_font_session(previous_activation);
    }

    #[test]
    fn web_font_sessions_do_not_overwrite_each_other() {
        // Two same-site tabs, one process (review fix): each
        // session registers the same family name with
        // different bytes. Navigating tab B must not change
        // tab A's faces or measurements, and activation
        // selects the tab being served.
        let tab_a = WebFontRegistryHandle::new();
        let tab_b = WebFontRegistryHandle::new();
        let serif_bytes: Arc<[u8]> = Arc::from(SERIF);
        let sans_bytes: Arc<[u8]> = Arc::from(SANS);
        let face = |bytes: Arc<[u8]>| WebFontFace {
            family: "Shared Name".to_string(),
            weight: 400,
            italic: false,
            bytes,
            unicode_ranges: Vec::new(),
        };
        let serif_face = face(Arc::clone(&serif_bytes));
        let _ = tab_a.set_page_web_fonts(vec![serif_face]);
        let _ = tab_b.set_page_web_fonts(vec![face(Arc::clone(&sans_bytes))]);

        // Tab B's navigation registered its own faces;
        // tab A's registry still holds the serif face.
        let a_faces = tab_a.page_web_fonts();
        assert_eq!(a_faces.len(), 1);
        assert_eq!(a_faces[0].bytes.as_ref(), SERIF);
        let b_faces = tab_b.page_web_fonts();
        assert_eq!(b_faces.len(), 1);
        assert_eq!(b_faces[0].bytes.as_ref(), SANS);

        let family = Value::String("Shared Name".to_string());
        let resolved_a =
            TextFont::from_values_in_session(Some(&family), None, None, tab_a.session());
        let resolved_b =
            TextFont::from_values_in_session(Some(&family), None, None, tab_b.session());
        assert_ne!(resolved_a.webfont_id, 0);
        assert_ne!(resolved_b.webfont_id, 0);
        assert_eq!(resolved_a.webfont_session, tab_a.session());
        assert_eq!(resolved_b.webfont_session, tab_b.session());
        let a_first = resolved_a.fallback_faces();
        assert_eq!(a_first[0].as_slice(), SERIF, "tab A keeps its serif face");
        let b_first = resolved_b.fallback_faces();
        assert_eq!(b_first[0].as_slice(), SANS, "tab B keeps its sans face");
        // Measurements stay apart: serif and sans advances differ.
        assert_ne!(
            shaped_width_em("Hamburgefonstiv", resolved_a),
            shaped_width_em("Hamburgefonstiv", resolved_b),
            "same family name, different bytes: widths must not mix"
        );

        // Activation selects the tab being served: resolving
        // with no session, then with tab A active, then tab
        // B active, follows the activation.
        let inactive = TextFont::from_values(Some(&family), None, None);
        assert_eq!(
            inactive.webfont_id, 0,
            "no ambient session resolves nothing"
        );
        let prev = begin_web_font_session(tab_a.session());
        let active_a = TextFont::from_values(Some(&family), None, None);
        assert_eq!(active_a.webfont_session, tab_a.session());
        let prev_b = begin_web_font_session(tab_b.session());
        let active_b = TextFont::from_values(Some(&family), None, None);
        assert_eq!(active_b.webfont_session, tab_b.session());
        end_web_font_session(prev_b);
        end_web_font_session(prev);

        tab_a.clear_page_web_fonts();
        tab_b.clear_page_web_fonts();
    }

    #[test]
    fn gated_web_face_extents_help_come_from_the_shaping_face() {
        // A `unicode-range`-gated web face (Cyrillic only)
        // must not supply extents for Latin text it never
        // shapes (review fix): the run's extents come from
        // the bundled face that shaped it.
        let handle = WebFontRegistryHandle::new();
        let serif_bytes: Arc<[u8]> = Arc::from(SERIF);
        let _ = handle.set_page_web_fonts(vec![WebFontFace {
            family: "Gated Extents Face".to_string(),
            weight: 400,
            italic: false,
            bytes: serif_bytes,
            unicode_ranges: vec![(0x0400, 0x04FF)],
        }]);
        let resolved = TextFont::from_values_in_session(
            Some(&Value::String("Gated Extents Face".to_string())),
            None,
            None,
            handle.session(),
        );
        assert_ne!(resolved.webfont_id, 0);
        let sans_font = TextFont {
            family: GenericFamily::Sans,
            ..TextFont::default()
        };
        // Latin text is outside the gate: extents are the
        // fallback (sans bundle) face's, not the gated
        // serif's. `resolved` keeps sans as its generic
        // fallback family, so the shaping face is bundled.
        let latin = ascent_descent_for_run_em("Hello", resolved);
        assert_eq!(
            latin,
            ascent_descent_em(sans_font),
            "gated-out Latin run takes the shaping face's extents"
        );
        // Cyrillic text is inside the gate (and covered):
        // extents are the web face's.
        let cyrillic = ascent_descent_for_run_em("ж", resolved);
        assert_eq!(
            cyrillic,
            ascent_descent_em(TextFont {
                family: GenericFamily::Serif,
                ..TextFont::default()
            }),
            "in-range run takes the web face's extents"
        );
        handle.clear_page_web_fonts();
    }

    const TWEMOJI: &[u8] = include_bytes!("../tests/fixtures/fonts/twemoji-colr.ttf");

    #[test]
    fn color_layers_read_colrv0_cpal_layers_and_fail_closed() {
        use skrifa::MetadataProvider;
        let font = skrifa::FontRef::new(TWEMOJI).expect("fixture parses");
        let grinning = font
            .charmap()
            .map('\u{1F600}')
            .expect("fixture covers emoji");
        let layers = color_layers(TWEMOJI, grinning.to_u32()).expect("COLRv0 layers resolve");
        assert!(!layers.is_empty(), "emoji must carry colour layers");
        // Grinning face: yellow face, dark eyes, white teeth
        // (CPAL palette 0, RGBA from the BGRA color records).
        assert_eq!(layers.len(), 3, "{layers:?}");
        assert_eq!(layers[0].color, [255, 204, 77, 255], "{layers:?}");
        assert_eq!(layers[2].color, [255, 255, 255, 255], "{layers:?}");
        for layer in &layers {
            assert_ne!(layer.glyph_id, 0, "{layer:?}");
        }
        // A face with no COLR/CPAL tables, the .notdef glyph
        // and unparseable bytes all resolve to no colour
        // glyph (the single-colour path applies).
        assert!(color_layers(SANS, grinning.to_u32()).is_none());
        assert!(color_layers(TWEMOJI, 0).is_none());
        assert!(color_layers(b"not a font", grinning.to_u32()).is_none());
        // Truncating the tables away from the font header
        // fails closed rather than panicking or guessing.
        assert!(color_layers(&TWEMOJI[..16], grinning.to_u32()).is_none());
    }

    #[test]
    fn colour_emoji_advance_comes_from_the_chosen_face() {
        // The Twemoji face has units-per-em 512 and a 512
        // unit emoji advance: shaped width is one em, not the
        // bundled .notdef advance, and the face shapes the
        // emoji before the bundle falls back.
        let handle = WebFontRegistryHandle::new();
        let previous = begin_web_font_session(handle.session());
        let _ = handle.set_page_web_fonts(vec![WebFontFace {
            family: "Colour Emoji Probe".to_string(),
            weight: 400,
            italic: false,
            bytes: Arc::from(TWEMOJI),
            unicode_ranges: Vec::new(),
        }]);
        let font = TextFont::from_values(
            Some(&Value::String("Colour Emoji Probe".to_string())),
            None,
            None,
        );
        assert_ne!(font.webfont_id, 0);
        let faces = font.fallback_faces();
        assert_eq!(faces[0].as_slice(), TWEMOJI);
        assert_eq!(faces[0].units_per_em(), 512.0);
        let width = shaped_width_em("\u{1F600}", font);
        assert!((width - 1.0).abs() < 1e-6, "emoji advance {width} em");
        assert!(
            face_has_color_glyph(TWEMOJI, '\u{1F600}'),
            "chosen face must own the colour glyph"
        );
        handle.clear_page_web_fonts();
        end_web_font_session(previous);
    }

    fn face_has_color_glyph(bytes: &[u8], ch: char) -> bool {
        use skrifa::MetadataProvider;
        let font = skrifa::FontRef::new(bytes).expect("fixture parses");
        font.charmap()
            .map(ch)
            .and_then(|glyph| color_layers(bytes, glyph.to_u32()))
            .is_some()
    }
}
