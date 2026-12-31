# WOFF / WOFF2 test fixtures (M3-128)

Generated from the bundled `NotoSerif.ttf` and
`NotoSerif-Bold.ttf` faces (`crates/spiral-gyre/assets/fonts/`,
SIL Open Font License, see `LICENSE-Noto-OFL.txt` there):

- `noto-serif.woff` — WOFF 1.0, zlib-compressed per table.
- `noto-serif.woff2`, `noto-serif-bold.woff2` — WOFF 2.0,
  Brotli stream with the glyf/loca transform and the hmtx
  transform where applicable.
- `noto-serif-null.woff2` — WOFF 2.0 with glyf/loca/hmtx
  null transforms (container-only control).

They are test inputs only: `spiral-gyre`'s decoder tests compare
their decoded shaping against the original sfnt, and
`crates/spiral-browser/tests/page_fonts.rs` draws them
pixel-for-pixel against the direct-serif pages.
