---
id: M2-14
title: Tiled rendering — layout-to-paint glue and picture cache
status: done
branch: task/M2-14
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on:
  - M1-03
owns:
  - crates/spiral-paint/
  - crates/spiral-render/
  - crates/spiral-gyre/
  - crates/spiral-browser/
  - crates/spiral-theme/
  - crates/spiral-ui/
accept:
  - "cargo test -p spiral-paint -p spiral-render -p spiral-gyre"
  - "just check"
---

# M2-14 — Tiled rendering — layout-to-paint glue and picture cache

Retained display list generated from real Gyre output (replacing the hand-built hello-world list), dirty-rect invalidation, and a tile/picture cache above the software renderer — the architecture WebRender, Chromium, and Ladybird converged on independently. vello_cpu may sit behind the tile interface as interim rasterizer; wgpu 31 pinned hard if touched. Display-list diffing only if the tile cache needs it. M1-03 screenshot fixture is the regression gate. Finishing spiral-theme system-preference detection (the stubbed System arm) lands here too, as windowed-shell surface work.

## Result

Done. All changes stay inside `owns:` (no `Cargo.toml`/`Cargo.lock`
changes: paint names the stylesheet type through Gyre's
re-export instead of a new `spiral-fmt` edge, precisely so the
lockfile-outside-`owns:` problem never arises).

**Gyre (`crates/spiral-gyre/src/style.rs`, `lib.rs`).**
`ResolvedStyle` gained `color` (inherited), `background_color`,
per-side `border-*-color`, and `opacity` (clamped 0..1), resolved
through the existing cascade (`border-color` and the `border`
shorthand expand colours too; a colourless `border` shorthand
resets to `currentColor`). New helpers: `css_color()` (hex/named
`Value::Color` plus clamped `rgb()`/`rgba()`), `BorderSide`,
`border_color(side)`, `font_size_px()`, and a `Stylesheet`
re-export. Six new colocated tests pin inheritance, shorthand
expansion/reset, clamping, and conversions.

**Paint (`crates/spiral-paint/src/lib.rs`).** `PaintEngine::paint`
now takes `(dom, layout, stylesheet)` and generates the retained
display list from real Gyre output: element backgrounds
(border-box), border strips (explicit colour or `currentColor`),
text runs at Gyre positions in the inherited colour/font size,
and `PushLayer`/`PopLayer` wrapping for `opacity < 1`. The old
layout-only white-fill walk is gone. Added the retained-list
machinery the tile cache needs: `PaintRect` (normalising,
non-finite-safe geometry), `RenderOp::bounds()` (conservative for
text/strokes), `DisplayList::sublist_for_rect()` (tile filtering
that keeps `Clip`/`Transform` structure — children tested in
child space via the inverse transform — and layer pairs intact),
`DisplayList::diff_bounds()` (prefix diff of two lists), and
`DirtyRegion` (dirty-rect accumulation). `RenderOp` now derives
`PartialEq` for the diff. 16 unit tests + rewritten surface test.

**Render (`crates/spiral-render/src/tile.rs`, `software.rs`).**
New `TileCache`: fixed-size tiles, each rasterised from its
filtered sub-list into a tile-sized `SoftwareRenderer` and cached
with an FNV-1a content fingerprint; hits require fingerprint
match and no dirty intersection; bounded LRU eviction (capacity
0 disables storage); `invalidate`/`invalidate_all`; hit/miss
counters. The software rasteriser sits behind this tile interface
as the interim rasteriser — neither `vello` nor `wgpu` was
touched, so the task's hard wgpu-31 pin condition was not
triggered (workspace pin stays at 29, in the root manifest this
task does not own). `SoftwareRenderer::from_pixels` added with a
dedicated `PixelBufferSize` error. One real bug found by the new
tests and fixed: glyph placement truncated toward zero
(`-4.6 as i32 == -4`), which is not translation-invariant —
fractional text crossing a tile edge shifted by a pixel in tile
space; the blitter now floors. Tests pin tile-frame equality
against direct rendering (fills, text, clip, transform, layer,
image, stroke, edge tiles), fractional-boundary text, cache
hits, dirty-only re-raster, fingerprint invalidation, eviction,
and error propagation.

**Browser (`slice.rs`, `shell.rs`, `display_list.rs`,
`theme.rs`).** The slice's hand-rolled `build_text_ops` bridge is
deleted: `render_html` paints via `PaintEngine` and renders
through `TileCache`. The hello-world list is rebuilt on a real
Gyre-laid-out document (logo placeholder box, centred headline,
accent rule); the canvas fill and status strip remain
deliberately shell-owned chrome. `BrowserShell` retains the last
display list and the tile cache: later frames dirty only the
`diff_bounds` region (first frame fully dirty), and
`render_active_tab` is now `&mut self`. New tests: styled
background reaches PNG pixels end-to-end, second shell render
serves every tile from cache with byte-identical PNG, Gyre-built
hello list contents, and system-theme resolution through the
browser bridge.

**Theme (`crates/spiral-theme/src/lib.rs`).** The stubbed
`System` arm is finished: `SystemPreference` (Light/Dark),
`detect_system_preference()` (macOS `defaults`, Linux `gsettings`,
Windows `AppsUseLightTheme` registry probe; best-effort,
non-panicking, Light fallback when nothing answers — the old
stub's always-dark behaviour was unreachable and unconsumed),
`with_system_preference()` injection, `set_system_preference()`,
`system_preference()`, and `resolved_mode()`. Tests pin
injected-preference resolution and updates; the host probe itself
is only contract-tested (total, non-panicking).

**spiral-ui** is untouched and remains frozen `pub(crate)`
(ADR 0010): its unfreeze condition is a windowed-shell consumer,
and no window exists yet; wiring its duplicate tab model into the
shell would add a second state owner for no surface gain.

**Commands run (exact, with outcomes):**

- `bash scripts/doctor.sh` — healthy.
- `cargo test -p spiral-paint -p spiral-render -p spiral-gyre` —
  PASS (gyre 65+38+1+6, paint 16+1, render 26+1; run twice, after
  the final edits as well).
- `just check` — ALL GREEN (fmt, clippy `-D warnings`, full
  workspace tests, build, orphan audit 0 orphans, doc-drift 0).
  First run failed clippy on two nits in new code (needless
  lifetime, `chunks_exact`); fixed, re-ran green.
- M1-03 fixture gate (`cargo test -p spiral-browser --test
  slice_integration slice_png_differs_between_pages --
  --nocapture`): alpha 5509 bytes fnv `276e512c4f6f8313`, beta
  6092 bytes fnv `060d655c367c7d8e` — byte-identical to the
  pre-change baseline measured before editing. (The committed
  `alpha-slice.png`/`beta-slice.png` fixtures were already stale
  relative to current output before this task — 5662/6416 bytes
  from the M1-03 era — so the gate is the integration test plus
  this before/after equality, not a committed-byte match.)
- `cargo check -p spiral-theme --target x86_64-pc-windows-msvc
  --locked` — PASS (Windows probe arm cross-checks; the Linux
  arm shares the same helper signatures but the Linux target is
  not installed locally, so it is first compiled by Linux CI).
- `bash scripts/audit-orphan-exports.sh --strict <crate>` for
  gyre/paint/render/theme — informational only: paint is fully
  wired outside its home crate; the new `TileCoord` and
  `detect_system_preference` have no outside-home consumer yet
  and join the recorded strict backlog (default gate is green).

**Left open:** a `vello_cpu`/GPU rasteriser behind the tile seam
(M3 windowed shell); `background` shorthand and `border-<side>`
shorthands and percentage `opacity` are not resolved in Gyre;
paint order is tree order (no stacking contexts); `<head>`/
`<title>` text still paints exactly as before (pre-existing UA
`display` gap, locked by the fixture gate); `spiral-ui`
unfreezing awaits the windowed shell.
