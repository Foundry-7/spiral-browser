---
id: M3-128
title: WOFF and WOFF2 web fonts
status: done
branch: task/M3-128
agent: opencode/openrouter/~deepseek/deepseek-flash-latest
depends_on:
  - M3-69
owns:
  - crates/spiral-gyre/
  - crates/spiral-render/
  - crates/spiral-browser/tests/page_fonts.rs
  - tasks/M3-128-woff-woff2-web-fonts.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test page_fonts"
  - "just check"
---

# M3-128 — WOFF and WOFF2 web fonts

M3-69 (ADR 0054) downloads `@font-face` candidates through the shared
subresource loader and accepts sfnt payloads; WOFF and WOFF2 payloads
are skipped by `format(...)` hints and refused by sfnt validation until
this task.

## Goal

1. Decode WOFF 1.0 (zlib-compressed tables) and WOFF 2.0 (Brotli
   container plus the glyf/loca transform) into sfnt faces in Gyre's
   font-bytes path, behind a bounded decoded-size cap, so a downloaded
   WOFF/WOFF2 face registers and joins family/weight/style selection
   exactly as a TTF/OTF face does.
2. Reject malformed, truncated, oversized or unsupported-transform
   payloads with named refusals and no unchecked allocation from
   page-supplied bytes.
3. Extend `page_fonts` with loopback WOFF and WOFF2 faces drawn
   pixel-for-pixel like the direct-TTF page; if a WOFF2 transform subset
   is deferred, record it as a named gap with its own task instead of a
   silent skip.

## Integration sketch

Renderer `load_page_fonts` (fetch through the shared subresource loader
under the document `SecurityContext`) → Gyre `is_valid_font_bytes` and
face parsing decode WOFF/WOFF2 in-process → the page web-font registry →
layout measurement and paint. Boundary: page bytes reach the decoder
only through the loader's policy and budget path; decoding adds no file
or network access and no sandbox rule.

## Reachability

Window and agent/MCP sessions → renderer `load_page_fonts` →
`slice::fetch_web_font` / `decode_data_font` (`is_valid_font_bytes`) →
Gyre `decode_font_bytes` (WOFF 1.0 zlib and WOFF 2.0 Brotli with the
glyf/loca and hmtx transforms) → `WebFontRegistry::from_faces` stores
the decoded sfnt bytes → `FontFaceSource`/`WebFontFace` → `TextFont`
resolution → layout measurement and `SoftwareRenderer` outline drawing.
Not reachable from the browser-process PNG slice (ADR 0044 subset;
parity is M3-64).

## Result

Implemented M3-128 in Gyre's font-bytes path, keeping all changes
inside `owns:` (plus `Cargo.lock` and `CHANGELOG.md`):

- **Decoder (`crates/spiral-gyre/src/woff.rs`).** New private module
  re-exported through `fonts`: `decode_font_bytes`,
  `FontDecodeError` (named variants for unsupported format/collection,
  truncation, oversized, invalid header, malformed table/transform
  data, decompression failure, unsupported transform version and
  invalid sfnt) and `MAX_DECODED_FONT_BYTES` (16 MiB).
  WOFF 1.0 reconstructs sfnt tables from per-table zlib streams; WOFF
  2.0 decodes the Brotli stream, `UIntBase128`/`255UInt16` values and
  table directory, reconstructs transformed glyf/loca (simple,
  composite, instructions, bounding-box bitmap, overlap bitmap, short
  and long loca) and hmtx tables, rejects unsupported transform
  versions and writes an sfnt with recomputed table checksums and
  `checkSumAdjustment`. Every allocation is bounded by the declared
  lengths and the decoded-size cap. `fonts::is_valid_font_bytes` now
  validates WOFF/WOFF2 through the same decoder, and
  `WebFontRegistry::from_faces` decodes containers to owned sfnt bytes
  before registering (named refusal logged on failure); raw sfnt faces
  remain borrowed/cloned bytes.
- **Fixtures and tests.** `crates/spiral-gyre/tests/fixtures/fonts/`
  holds WOFF 1.0, WOFF 2.0 (transformed glyf/loca + hmtx; bold; and a
  null-transform control) generated from the bundled Noto Serif faces
  (provenance in its README). Colocated `woff::tests` cover
  WOFF/WOFF2/null-transform shaping equal to the original sfnt, bold
  WOFF2, and named refusals for bad signatures, truncated/corrupt
  containers, oversized declared tables, unsupported transforms and
  malformed glyf streams. `crates/spiral-browser/tests/page_fonts.rs`
  adds loopback `/serif.woff`, `/serif.woff2`, `/serif-bold.woff2`
  and truncated `/serif-broken.woff2` routes: WOFF 1.0, WOFF 2.0 and
  bold WOFF 2.0 draw pixel-for-pixel the direct-serif/bold-serif
  pages, and the truncated container falls back to the bundled sans
  page.
- **Audit-named doc line.** `docs/product-feature-map.md` moved
  M3-128 from its open column to landed (the path
  `scripts/audit-doc-drift.sh` named when the task flipped to done).
- **Scope note (outside `owns:`).** The renderer's `format()` hint
  allowlist in `crates/spiral-browser/src/bin/spiral-renderer.rs`
  (M3-69) still skips explicit `format('woff')`/`format('woff2')`
  candidates; WOFF/WOFF2 candidates with a bare `url(...)` or `data:`
  reference now decode end to end. That file is not in this task's
  `owns:`, so it was not edited; the new `page_fonts` WOFF/WOFF2
  routes exercise the bare-`url(...)` path and the data-URL path goes
  through the same `is_valid_font_bytes` decoder.

Verification (exact commands, final code):

- `bash scripts/doctor.sh` — healthy (all checks ok).
- `cargo test -p spiral-gyre --lib woff::tests` — 4 passed, 0 failed.
- `cargo test -p spiral-browser --test page_fonts` — 5 passed,
  0 failed, 1 ignored (screenshot capture); accept command 1.
- `cargo clippy --locked -p spiral-gyre -p spiral-browser
  --all-targets -- -D warnings` — clean (only the pre-existing
  workspace manifest warnings).
- `just check` — **ALL GREEN** (fmt, clippy, full test suite, build,
  orphan exports, tool-coverage and doc drift); accept command 2.