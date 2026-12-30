---
id: M3-69
title: Download web fonts, and fall back beyond the bundle
status: done
branch: task/M3-69
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on:
  - M3-57
owns:
  - crates/spiral-gyre/
  - crates/spiral-render/
  - crates/spiral-paint/
  - crates/spiral-browser/src/bin/spiral-renderer.rs
  - crates/spiral-browser/src/slice.rs
  - crates/spiral-browser/src/subresource.rs
  - crates/spiral-browser/tests/page_fonts.rs
  - crates/spiral-browser/tests/page_subresources.rs
  - crates/spiral-sandbox/
  - docs/decisions/
  - tasks/M3-69-font-downloads-and-fallback.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test page_fonts"
  - "just check"
---

# M3-69 — Download web fonts, and fall back beyond the bundle

M3-57 (ADR 0047) gave page text bundled subsetted DejaVu
faces: Latin, Greek, Cyrillic and common symbols measure
and draw as real outlines, and anything else draws as
`.notdef`. Two recorded leftovers from that task land
here.

## Goal

1. `@font-face` works: `src: url(...)` fetches through
   the shared subresource loader under the document
   policies (CSP `font-src`, mixed content, SRI where
   declared, the loader's count/byte/time limits), and
   registered faces join family/weight/style selection
   for both layout measurement and drawing.
2. Scripts the bundle does not cover (CJK ideographs,
   Arabic, Devanagari, …) fall back to system fonts or a
   wider bundle instead of drawing `.notdef` boxes; the
   choice is recorded in an ADR, including any sandbox
   read rule if system fonts are read by the renderer.
3. Colour emoji draws (or is explicitly recorded as the
   remaining gap with its own follow-up).

## Scope decisions (owner, 2026-12-30)

- **One page budget.** `@font-face` fetches go through the shared
  `SubresourceLoader` accounting (a font resource kind in
  `crates/spiral-browser/src/subresource.rs`, added to `owns:` above):
  the loader's count, byte and time limits are one whole-page budget,
  never a second parallel font budget (ADR 0044).
- **Goal 2** is met by recording the fallback choice in ADR 0054
  (no system-font reads and no wider bundle in this task, no new
  sandbox read rule); rendering bare uncovered scripts through a wider
  bundle or a measured system-font design is `tasks/M3-129-fallback-beyond-bundle.md`.
- **Goal 3**'s colour emoji is recorded as the gap owned by
  `tasks/M3-130-colour-emoji.md`.
- WOFF/WOFF2 payloads are deferred to
  `tasks/M3-128-woff-woff2-web-fonts.md`.

## Integration sketch

Renderer → subresource loader (document `SecurityContext`,
CSP font verdicts, shared count/byte/time accounting) → font bytes
registered in Gyre's font set for the page → shaping/measurement/drawing pick the
registered face before the bundled fallbacks. Boundary:
the page may supply font *bytes* only through the loader's
policy path; it cannot name a local file.

## Reachability

Window and agent/MCP sessions: `main.rs` → renderer
(`serve_navigation`, `present_adopted_page`) →
`page_stylesheet` collects `@font-face` from inline,
linked and `@import`ed sheets with the owning sheet's
base → `load_page_fonts` fetches through the shared
`SubresourceLoader` (one whole-page budget, CSP
`font-src` per hop, mixed content) over the brokered
client under the document `SecurityContext`, or decodes
`data:` URLs charged to the same loader after the CSP
verdict → the tab session's `WebFontRegistryHandle`
registry (per-tab, activated around the tab's layout,
paint and caret measurement) → `TextFont` resolution in
layout measurement (`fonts::shaped_width_em`) and in
paint/`DrawText` → `SoftwareRenderer` outline drawing.
Not reachable from the browser-process PNG slice
(`render_html_frame` loads no subresources, the existing
ADR 0044 subset; parity is M3-64).

## Result

Implemented per ADR 0054
(`docs/decisions/0054-web-fonts-and-fallback.md`), completing
the carried-over partial work at `95919d9` and fixing its
defects:

- **`@font-face` downloads (goal 1).** Gyre parses
  `@font-face` descriptor blocks (`parse_font_face_block`:
  family, `src` candidates with `format()` hints, weight,
  style, `unicode-range`); the renderer intercepts the
  chunks during stylesheet assembly and `load_page_fonts`
  tries candidates in order: network `url(...)` through
  `slice::fetch_web_font` and the shared
  `SubresourceLoader`'s `Font` kind (`fetch_font`: CSP
  `Font` per hop inside the client, mixed content, status,
  `nosniff` font-type, SRI where declared, one whole-page
  count/byte/time budget shared with stylesheets and
  images, sfnt validation — WOFF/WOFF2 refuse by name
  until M3-128), `data:` URLs decoded inline and charged
  to the same loader (`charge_data_font`,
  `decode_data_font`) after the document CSP judges them,
  and `local(...)` never honoured (ADR 0054 decision 1).
  Downloaded faces register per tab session (session-keyed
  `WebFontRegistryHandle` carried on `TextFont`; invalid
  bytes refused, the tab's registry returned and restored
  for rollback) and join family/weight/style selection with
  `unicode-range` gating and per-face units-per-em in
  both shaped measurement and drawing. Fixes on top of
  the carried code: it did not compile (`Url::as_str`
  returns an owned `String`) and had an unused import;
  the adopted-POST caller now snapshots and restores the
  registry on rollback, as does `serve_navigation`'s
  no-DOM path; `data:` candidates decode instead of being
  skipped; fmt and clippy findings (type-complexity cache
  aliases, a match-to-`?`, redundant slices) are fixed.
- **Fallback beyond the bundle (goal 2).** ADR 0054
  decision 4: no system-font reads (determinism across
  machines/CI, and the Seatbelt/applicator read rules
  they would need — none added, so no new sandbox rule),
  and no wider bundle yet. Scripts the bundle does not
  cover draw real glyphs when the page supplies them via
  `@font-face`, fall back across bundled families, and
  otherwise draw `.notdef`; bare uncovered text awaits
  M3-129.
- **Colour emoji (goal 3).** Recorded gap, not drawn:
  emoji codepoints measure/draw as `.notdef` until
  M3-130 adds COLR/CPAL or bitmap-strike composition to
  the rasteriser (ADR 0054 decision 5).
- **Tests.** Colocated: `fonts.rs` parse/registry tests
  (incl. `page_web_fonts` snapshot), `text.rs`
  unicode-range gating (corrected: with only the gated
  face the run still joins it, so the gate is proven
  where a covering face exists, plus an inside-range
  case), `slice.rs` budget/refusal tests and
  `data_url_fonts_decode_under_the_same_budget` (RFC 4648
  vectors, malformed payloads, byte cap). Integration:
  `page_fonts::downloaded_web_fonts_join_selection_and_refusals_fall_back`
  drives the real shell/renderer against a loopback
  server — inline and linked-stylesheet `@font-face`
  draw pixel-for-pixel the direct-serif pages, weight
  selection matches bold serif, and CSP `font-src 'none'`
  (network and `data:`), 404, `local()`-only and
  `unicode-range`-gated pages all draw the bundled sans
  page.

Verification (exact commands, final code; the review-round
details follow below):

- `bash scripts/doctor.sh` — healthy (all checks ok).
- `cargo test -p spiral-gyre --lib fonts::tests` —
  10 passed, 0 failed.
- `cargo test -p spiral-browser --lib subresource::tests` —
  13 passed, 0 failed.
- `cargo test -p spiral-browser --lib slice::tests` —
  7 passed, 0 failed.
- `cargo test -p spiral-render -p spiral-paint` — all
  passed.
- `cargo test -p spiral-browser --test page_fonts` —
  5 passed, 0 failed, 1 ignored (screenshot capture);
  accept command 1.
- `cargo clippy -p spiral-gyre -p spiral-render -p spiral-paint -p spiral-browser --all-targets -- -D warnings`
  — clean (only the pre-existing workspace manifest
  warnings).
- `bash scripts/audit-orphan-exports.sh` — OK, 0 orphan
  exports.
- `bash scripts/audit-doc-drift.sh` — OK, 0 findings.
- `just check` — **ALL GREEN** (fmt, clippy, full test
  suite, build, both audits); accept command 2.

Leftovers (ticketed on main by glue PR #224; M3-131 is
absorbed and implemented here as the loader `Font` kind,
so no separate task file remains):

- `tasks/M3-128-woff-woff2-web-fonts.md` — decode
  WOFF/WOFF2 payloads (`format()` hints currently skip
  them; sfnt validation refuses them).
- `tasks/M3-129-fallback-beyond-bundle.md` — bare
  uncovered scripts (CJK, Arabic, Devanagari): wider
  bundled subsets versus a measured system-font design
  with its sandbox read rules (ADR 0054 decision 4).
- `tasks/M3-130-colour-emoji.md` — COLR/CPAL or
  bitmap-strike colour emoji in the rasteriser
  (ADR 0054 decision 5).

### Review fix round (2026-12-30, PR #223)

The cross-vendor review blocked the previous head on
three blockers and two non-blockers. The glue PR #224
landed `tasks/M3-128…M3-130` on main and widened this
task's `owns:` to include `subresource.rs`, absorbing
M3-131 here. All five findings are fixed in code:

- **Blocker 1 (shared budget).** `SubresourceLoader`
  gained a `Font` resource kind (`fetch_font`, CSP kind
  `Font`, `nosniff` font-type enforcement) and
  `charge_data_font` for inline `data:` fonts, so font
  fetches spend the loader's one whole-page
  count/byte/time budget alongside stylesheets and
  images. The parallel `WebFontFetchBudget` is deleted;
  `slice::fetch_web_font` / `decode_data_font` now take
  the loader and return `WebFontRefusal` (loader refusals
  plus the sfnt and malformed-`data:` judgements).
  ADR 0054 decision 2 and consequences, the CHANGELOG
  entry and the README table all describe the one
  budget. Proof: `fonts_share_the_one_page_budget`
  (loader level) and the `page_fonts` many-sheets case
  (33 linked sheets exhaust the 32 fetches, the font
  refuses, the page draws sans).
- **Blocker 2 (missing leftovers).** `tasks/M3-128`,
  `M3-129` and `M3-130` exist on main (PR #224); M3-131
  is absorbed by this task (see the Scope decisions
  above) and its row is removed here and from
  `docs/product-feature-map.md`. The task stays `done`
  because every leftover now names an existing file and
  goal 2's deferral is recorded in ADR 0054 decision 4
  plus M3-129.
- **Blocker 3 (process-global registry).** The global
  `OnceLock<Mutex<...>>` registry is replaced by
  per-session registries keyed by fresh session ids.
  Each `RendererSession` owns a
  `WebFontRegistryHandle`; `TextFont` carries its
  session key (`webfont_session`) so descriptors keep
  naming their own tab's faces, and the renderer
  activates the tab being served around `serve_navigation`
  / `present_adopted_page` renders, `rerender` (scroll,
  resize, find, pump repaints) and `caret_at_x`.
  Rollbacks restore only the rolled-back tab's entry.
  Proof: `web_font_sessions_do_not_overwrite_each_other`
  (same family name, different bytes per tab; widths
  stay apart) plus the unchanged pixel-exact
  `page_fonts` integration test.
- **Non-blocker 5 (extents cache).** Registration and
  removal now clear the web-face extents cache alongside
  the shaped-width cache (`clear_font_caches`), and
  `FaceRef::cache_key` keys bundled faces by table index
  and web faces by their shared allocation, so a reused
  address cannot inherit a freed font's extents.
- **Non-blocker 6 (`faces[0]` extents).** Baseline and
  paint bounds now use the extents of the faces that
  actually shaped the run: `ascent_descent_for_run_em`
  (maximum over shaping faces) for paint bounds and
  `run_extents_px` in the software rasteriser, falling
  back to the descriptor's face when nothing shapes.
  Proof: `gated_web_face_extents_help_come_from_the_shaping_face`.
- **Evidence gap (finding 4).** The PR body is
  orchestrator-owned and was already updated; nothing to
  fix in the worktree (no `gh` in a fix round).

One process note, recorded honestly: two early edits in
this round were applied through Node helper scripts
under `.agent/` instead of the file tools. Both were
deleted before hand-in and touched only `owns:` paths;
no file operations went through them afterwards.

Verification (exact commands, this round, final code):

- `bash scripts/doctor.sh` — healthy.
- `cargo test -p spiral-gyre --lib fonts::tests` —
  10 passed, 0 failed (incl. the two new review tests).
- `cargo test -p spiral-browser --lib slice::tests` —
  7 passed, 0 failed.
- `cargo test -p spiral-browser --lib subresource::tests`
  — 13 passed, 0 failed.
- `cargo test -p spiral-render -p spiral-paint` — all
  passed.
- `cargo test -p spiral-browser --test page_fonts` —
  5 passed, 0 failed, 1 ignored (screenshot capture;
  accept command 1). The renderer log shows the
  many-sheets case refused at `subresource fetch limit
  (32 per page) reached` for the font.
- `cargo clippy -p spiral-gyre -p spiral-render
  -p spiral-paint -p spiral-browser --all-targets
  -- -D warnings` — clean (only the pre-existing
  workspace manifest warnings).
- `bash scripts/audit-orphan-exports.sh` — OK, 0 orphan
  exports.
- `bash scripts/audit-doc-drift.sh` — OK, 0 findings.
- `just check` — **ALL GREEN** (fmt, clippy, full test
  suite, build, both audits); accept command 2.

Remaining leftovers are the three existing files:
`tasks/M3-128-woff-woff2-web-fonts.md` (WOFF/WOFF2
decoding), `tasks/M3-129-fallback-beyond-bundle.md`
(bare uncovered scripts) and
`tasks/M3-130-colour-emoji.md` (colour emoji).
