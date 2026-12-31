# ADR 0056 — Wider bundled script fallback faces for uncovered scripts

- **Date:** 2026-12-31
- **Status:** Accepted (implemented on branch `task/M3-129`)
- **Task:** M3-129
- **Builds on:** ADR 0047 (bundled outline fonts), ADR 0054
  (web fonts and fallback; deferred this choice to M3-129)
- **Supersedes:** nothing.

## Context

ADR 0054 kept the bundled Noto subset (Latin, Greek, Cyrillic,
common symbols) and no system-font reads, so text in scripts the
bundle does not cover — CJK ideographs, Arabic, Devanagari, … —
still drew `.notdef` boxes unless the page supplied a face through
`@font-face`. M3-129 asks for the measured decision between a wider
bundled subset and a system-font design, and for uncovered-script
pages without `@font-face` to draw real glyphs through the chosen
path, with a covering `@font-face` still winning.

## Measurement

The current bundle is 2,007,640 bytes across ten subsetted Noto
faces. Candidate full static regular Noto TTF instances from the
Google Fonts CSS API (v33 Arabic and Devanagari, v57 Japanese,
requested 2026-12-31 with the legacy user-agent TTF block) measure:

| Face | Bytes | Script coverage (cmap) |
|---|---:|---|
| `NotoSansArabic.ttf` | 192,144 | Arabic block 256/256, 3,122 codepoints total |
| `NotoSansDevanagari.ttf` | 215,028 | Devanagari block 128/128, 1,102 codepoints total |
| `NotoSansJP.ttf` | 5,703,608 | CJK unified ideographs 12,747/20,992, hiragana 93/96, katakana 96/96, 33,464 codepoints total |

All three parse with skrifa and share units-per-em 1000. Adding
them takes the embedded bundle from 2,007,640 to 8,118,420 bytes
(+6,110,780 bytes, 4.0× total); the Japanese face is 93% of the
increase.

On the measurement machine a system-font stand-in,
`/System/Library/Fonts/Supplemental/Arial Unicode.ttf`, is
23,278,008 bytes and covers a similar range. Reading system fonts
would add per-platform discovery and a new renderer sandbox read
rule (macOS Seatbelt file rules, Linux Landlock rules, Windows
AppContainer grants), widen the renderer's trusted read surface,
make rendered pages depend on which fonts each OS, CI runner and
user machine happens to carry, and fail differently across hosts;
it saves binary bytes but not complexity or determinism.

## Decision

1. **A wider bundled subset: three full regular Noto script faces.**
   `spiral_gyre::fonts` embeds `NotoSansArabic.ttf`,
   `NotoSansDevanagari.ttf` and `NotoSansJP.ttf` (OFL 1.1, the same
   licence file as the existing Noto faces). No system font is read
   and no sandbox read rule is added; the renderer's sandbox surface
   is unchanged. The measured 6.11 MB is the price of deterministic,
   byte-identical rendering on every host and CI runner, matching
   ADR 0047's fixture culture.
2. **Ordering gives the page's own faces priority.** Those faces are
   appended after the web faces and the bundled family faces in
   `TextFont::fallback_faces`; shaping picks the first face covering
   each character, so Latin/Greek/Cyrillic still use the existing
   family faces, a covering `@font-face` face still wins for its
   characters, and only characters no earlier face covers reach the
   script fallback faces.
3. **Regular cuts only, named gaps unchanged.** The script fallback
   faces are single regular cuts (a bold/italic request on an
   uncovered script draws the regular fallback). Colour emoji
   remains M3-130 and TTC/OTC collections and colour-font tables
   remain M4-13. Scripts outside Arabic, Devanagari and the Japanese
   face's coverage (for example Hangul) still draw `.notdef`; this
   bundle covers the three scripts named in ADR 0054 and M3-129.

## Consequences

- Bare Arabic, Devanagari and CJK-ideograph text draws real outlines
  through the same layout → paint → `SoftwareRenderer` path with no
  page-supplied font.
- The binary and repository grow by 6.11 MB; the Japanese face
  accounts for 5.70 MB. Subsetting that face further is possible if a
  future measurement justifies it.
- `page_fonts` proves both paths: a direct render in Arabic,
  Devanagari and CJK draws substantial, distinct glyph ink, and a
  loopback `@font-face` supplying a Devanagari face still draws the
  downloaded face instead of the bundled fallback through the
  confined renderer.

## Wiring

M3-129: `spiral_gyre::fonts` (`SCRIPT_FALLBACK_FACES` and
`TextFont::fallback_faces`, shared by shaped measurement, run extents
and `spiral-render` outline drawing), the bundled assets under
`crates/spiral-gyre/assets/fonts/`, and the `page_fonts` integration
tests.