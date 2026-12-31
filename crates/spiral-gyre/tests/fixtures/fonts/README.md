# Font test fixtures (M3-128, M3-129)

Generated from the bundled `NotoSerif.ttf` and
`NotoSerif-Bold.ttf` faces (`crates/spiral-gyre/assets/fonts/`,
SIL Open Font License, see `LICENSE-Noto-OFL.txt` there):

- `noto-serif.woff` — WOFF 1.0, zlib-compressed per table.
- `noto-serif.woff2`, `noto-serif-bold.woff2` — WOFF 2.0,
  Brotli stream with the glyf/loca transform and the hmtx
  transform where applicable.
- `noto-serif-null.woff2` — WOFF 2.0 with glyf/loca/hmtx
  null transforms (container-only control).
- `noto-devanagari-bold.ttf` — Noto Sans Devanagari Bold v33
  static TTF (Google Fonts CSS API, 2026-12-31; SIL Open Font
  License 1.1), used by `page_fonts` to prove a covering
  `@font-face` draws the downloaded face rather than the
  bundled regular Devanagari fallback (M3-129, ADR 0056).

They are test inputs only: `spiral-gyre`'s decoder tests compare
their decoded shaping against the original sfnt, and
`crates/spiral-browser/tests/page_fonts.rs` draws them
pixel-for-pixel against the direct-serif pages.
