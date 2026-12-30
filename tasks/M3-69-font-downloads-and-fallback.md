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
base → `load_page_fonts` fetches through the brokered
client under the document `SecurityContext` (CSP
`font-src` per hop, mixed content) with a budget
mirroring `SubresourceLoader` limits, or decodes `data:`
URLs under the same budget after the CSP verdict →
Gyre `set_page_web_fonts` registry → `TextFont`
resolution in layout measurement (`fonts::shaped_width_em`)
and in paint/`DrawText` → `SoftwareRenderer` outline
drawing. Not reachable from the browser-process PNG
slice (`render_html_frame` loads no subresources, the
existing ADR 0044 subset; parity is M3-64).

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
  `slice::fetch_web_font` (CSP `Font` kind per hop inside
  the client, mixed content, status, `nosniff` font-type,
  SRI where declared, count/byte/time budget mirroring
  the loader's limits, sfnt validation — WOFF/WOFF2 refuse
  by name until M3-128), `data:` URLs decoded inline
  under the same budget (`decode_data_font`) after the
  document CSP judges them, and `local(...)` never
  honoured (ADR 0054 decision 1). Downloaded faces
  register per page (`set_page_web_fonts`, invalid bytes
  refused, previous registry returned/snapshotted for
  rollback) and join family/weight/style selection with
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

Verification (exact commands, final code):

- `bash scripts/doctor.sh` — healthy (all checks ok).
- `cargo test -p spiral-gyre --lib fonts::tests` —
  8 passed, 0 failed.
- `cargo test -p spiral-gyre --lib text::tests` —
  8 passed, 0 failed.
- `cargo test -p spiral-browser --lib slice::tests` —
  7 passed, 0 failed.
- `cargo test -p spiral-browser --test page_fonts` —
  5 passed, 0 failed, 1 ignored (screenshot capture);
  accept command 1.
- `cargo clippy -p spiral-gyre -p spiral-render -p spiral-browser --all-targets -- -D warnings`
  — clean (only the pre-existing workspace manifest
  warnings).
- `bash scripts/audit-orphan-exports.sh` — OK, 0 orphan
  exports.
- `bash scripts/audit-doc-drift.sh` — OK, 0 findings.
- `just check` — **ALL GREEN** (fmt, clippy, full test
  suite, build, both audits); accept command 2.

Leftovers (task files for the orchestrator to create —
this PR's `owns:` cannot add `tasks/*` files):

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
- `tasks/M3-131-loader-font-kind.md` — fold font fetches
  into `SubresourceLoader`'s shared accounting (one
  page budget instead of the mirrored font budget).
