---
id: M3-129
title: Fallback beyond the bundle for uncovered scripts
status: done
branch: task/M3-129
agent: opencode/openrouter/~deepseek/deepseek-flash-latest
depends_on:
  - M3-69
owns:
  - crates/spiral-gyre/
  - crates/spiral-render/
  - crates/spiral-sandbox/
  - crates/spiral-browser/tests/page_fonts.rs
  - docs/decisions/
  - tasks/M3-129-fallback-beyond-bundle.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test page_fonts"
  - "just check"
---

# M3-129 — Fallback beyond the bundle for uncovered scripts

M3-69 (ADR 0054) kept the bundled font set and no system-font reads, so
text in scripts the bundle does not cover (CJK ideographs, Arabic,
Devanagari, …) still draws `.notdef` unless the page supplies a face via
`@font-face`. This task owns the recorded follow-up choice.

## Goal

1. Measure and decide between a wider bundled subset and a system-font
   design; the ADR records the decision with the measurement. If system
   fonts are read, the renderer's sandbox read rules and their
   macOS/Linux/Windows applicators land here, deterministic and
   fail-closed when absent.
2. Whichever path is chosen, uncovered-script text on a page without
   `@font-face` draws real glyphs through it instead of `.notdef`
   boxes; a covering `@font-face` face still wins for its characters.
3. Extend `page_fonts` with a hermetic page in an uncovered script that
   proves the drawn glyphs (for a system-font path, a committed fixture
   font stands in deterministically on CI).

## Integration sketch

Window/agent sessions → renderer text layout and paint (`spiral-gyre`
text/fonts, `spiral-render` rasteriser). If system fonts are chosen, the
renderer's sandbox gains the font-read rule through `spiral-sandbox` on
all three platforms; no new `unsafe` and no new allowlist. Boundary
crossed only then: renderer → OS font files under its existing sandbox.

## Reachability

`main.rs` (`--window` and agent sessions) → renderer text layout/paint →
`TextFont::fallback_faces` (web faces, then bundled family faces, then
the bundled Arabic/Devanagari/CJK script fallback faces) →
`SoftwareRenderer`. A page still cannot name a local file: `local()`
remains refused; fallback is engine-chosen.

## Result

Done (ADR 0056). Wider bundled subset chosen over system fonts after
measurement: three full regular Noto script faces embedded in
`spiral-gyre` (Arabic 192,144 B, Devanagari 215,028 B, Japanese
5,703,608 B; +6,110,780 B, bundle 2,027,640 → 8,138,420 B; all
units-per-em 1000). Measured coverage: Arabic block 256/256
(1,561 distinct codepoints total), Devanagari 128/128 (551),
CJK ideographs 12,747/20,992, hiragana 93/96, katakana 96/96,
16,732 distinct codepoints total for the Japanese face. System-font
design rejected because it would add a
new renderer sandbox read surface and per-platform discovery while
making rendering host-dependent (the macOS stand-in Arial Unicode.ttf
is 23,278,008 B); no sandbox rule changed. `TextFont::fallback_faces`
appends the three faces after web and family faces, so a covering
`@font-face` still wins and Latin/Greek/Cyrillic keep their existing
faces; measurement, extents and `spiral-render` drawing share the same
list. Provenance, subsetting note and sha256 hashes are in
`crates/spiral-gyre/assets/fonts/README.md`; `noto-devanagari-bold.ttf`
is a test-only fixture noted in `crates/spiral-gyre/tests/fixtures/fonts/README.md`.

Commands run in this worktree (macOS):

- `cargo test -p spiral-gyre fonts` — 12 passed, 0 failed (includes
  `script_fallback_faces_cover_uncovered_scripts` checking Arabic,
  Devanagari and CJK map to real non-`.notdef` glyphs from their
  fallback face and measure with it).
- `cargo test -p spiral-browser --test page_fonts` — 6 passed, 0
  failed, 1 ignored (`capture_fonts_screenshot`); includes
  `uncovered_script_text_draws_real_glyphs` (distinct same-length
  words in Arabic, Devanagari and CJK draw distinct ink) and the
  loopback shell test drawing Devanagari/CJK/Arabic fallback through
  the confined renderer with a covering Devanagari `@font-face`
  winning over the bundled fallback.
- `just check` — ALL GREEN (fmt, clippy `-D warnings`, workspace
  tests, build, orphan-exports, doc-drift).

Fix round (review 2026-12-31): corrected two factual errors in the
measurement record in ADR 0056 and this Result — the bundle totals
(`wc -c` over the ten original faces is 2,027,640 B; with the three
added faces 8,138,420 B; delta unchanged at +6,110,780 B) and the
total-codepoint counts (an independent format-12 cmap parse gives
1,561 Arabic, 551 Devanagari and 16,732 Japanese distinct codepoints;
the earlier figures had double-counted the duplicate unicode
subtables). Added the missing trailing newline to ADR 0056. No code
changed. Commands run in this fix round: `bash scripts/doctor.sh` —
healthy; `wc -c` over the thirteen `crates/spiral-gyre/assets/fonts/`
TTFs — 8,138,420 total (ten originals 2,027,640); independent cmap
distinct-codepoint parse (Node helper, removed after use) — 1,561 /
551 / 16,732; `cargo test -p spiral-browser --test page_fonts` — 6
passed, 0 failed, 1 ignored; `just check` — ALL GREEN.

Leftovers (each names its owner): colour emoji → M3-130;
TTC/OTC collections and colour-font tables → M4-13. The fallback
faces are regular cuts only (bold/italic requests on uncovered scripts
draw the regular fallback), and scripts outside Arabic, Devanagari and
the Japanese face's coverage still draw `.notdef`; this covers the
three scripts named in ADR 0054 and the task goal without widening the
bundle further.