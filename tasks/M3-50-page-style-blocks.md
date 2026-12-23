---
id: M3-50
title: Apply the page's own `<style>` rules
status: done
branch: task/M3-50
agent: opencode/muse-ember-1.1
depends_on:
  - M3-24
  - M3-40
owns:
  - crates/spiral-gyre/
  - crates/spiral-paint/
  - crates/spiral-browser/src/slice.rs
  - crates/spiral-browser/src/bin/spiral-renderer.rs
  - crates/spiral-browser/tests/page_styles.rs
  - tasks/M3-50-page-style-blocks.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test page_styles"
  - "just check"
---

# M3-50 — Apply the page's own `<style>` rules

Found in the 2026-12-23 plan check. `render_dom_core`
(`crates/spiral-browser/src/slice.rs`) gives layout and paint an empty
stylesheet, so only `style=""` attributes and the built-in sheet take
effect. A page's `<style>` blocks are ignored. The cascade already
supports author sheets (`CascadeStylesheets`, M2-08).

## Goal

1. The rules in every `<style>` element apply, in document order,
   through both layout and paint.
2. A `media` attribute, or an `@media` rule, that Gyre cannot evaluate
   yet does not apply by accident. Evaluating them is M3-13.
3. The document's CSP decides whether inline styles apply
   (`style-src`), as it does for inline scripts.
4. Styles added or changed by page script before the first paint count.

## Integration sketch

Renderer parse → page scripts → collect `<style>` sheets → CSP check
against the installed document `SecurityContext` → cascade → layout and
paint. Nothing crosses a process boundary.

## Reachability

`main.rs --window` → `ShellApp::navigate_to` → renderer
`serve_navigation` → `page_stylesheet` (collected after
`navigate_inner` has run the page's scripts, each block
CSP-filtered) → `slice::render_dom_frame_with_stylesheet` →
Gyre layout and paint, for every page loaded in a renderer.
`page_styles.rs` loads loopback pages through real renderer
processes and checks pixels. The browser-process refresh path
(`window.rs` `refresh_frame`, trusted surfaces) and the PNG
slice (`fetch_and_render`) still render with an empty author
sheet; parity is a leftover owned by M3-64.

## Result

Done. The renderer collects the document's `<style>` blocks
at render time — after `navigate_inner` has run the page's
scripts, so styles a script added or changed before the
first paint count — in document order
(`collect_page_styles` in `spiral-renderer.rs`, reusing the
raw-text walker the script collector uses). A present
`type` other than `text/css` is skipped. Each remaining
block is judged by the installed document `SecurityContext`
under the `style-src-elem` chain (`csp_allows_inline` with
`CspFetchKind::StyleElem`, nonce/hash included, exactly as
inline script is judged); refused blocks are logged and
skipped. Surviving blocks are split into top-level rules
(string/comment-aware) and parsed rule by rule, so one
construct the parser rejects (an `@font-face` block, a
`@keyframes` percentage selector) is skipped alone instead
of discarding the block's supported rules; the rules that
parse are concatenated into one author stylesheet, which
`serve_navigation` passes to the new
`slice::render_dom_frame_with_stylesheet`, so the same
rules reach both Gyre layout and paint through the existing
single-stylesheet cascade (`LayoutEngine::layout` /
`PaintEngine::paint` signatures unchanged, no Gyre or paint
change needed). `render_dom_frame` keeps its empty-sheet
behaviour for the browser-process and slice callers.

Goal 2 needed no new code in Gyre: `@media` contents already
never apply there (no media context; M2-08's documented
subset, pinned by its `media_rules_are_not_evaluated`
test). The `<style media>` gate is the renderer's: absent,
empty, or a comma list containing a bare `all`/`screen`
token applies; anything else (`print`, a query) does not
apply by accident. Evaluating media properly is M3-13.

Commands run (in this worktree, macOS):

- `cargo test -p spiral-browser --test page_styles` — 3 passed
  (`style_rules_apply_in_order_and_unevaluable_media_does_not`,
  `the_document_csp_decides_whether_a_style_block_applies`,
  `styles_added_or_changed_by_script_count`), through real
  renderer processes against a loopback server: a plain
  block applies, the later of two blocks wins,
  `media="screen"` applies, `media="print"` and an `@media`
  rule do not, `style-src 'none'` blocks, a matching nonce
  allows and a missing nonce blocks, and script-created and
  script-changed style elements apply.
- `just check` — ALL GREEN (fmt, clippy `-D warnings`, full
  workspace tests, build, orphan-exports and doc-drift
  audits). Two rounds of fix-up on the way: needless-borrow
  clippy errors in `slice.rs` and a useless-`format!` in the
  new test, both fixed and the gate re-run green. (Cargo
  prints pre-existing unused-dependency warnings for a few
  manifests on this toolchain; the gate passes with them.)

Leftovers (each names its owner):

- External stylesheets (`<link rel=stylesheet>`) do not
  load yet → M3-51.
- Media evaluation (`media` queries and `@media` rules
  actually matching) → M3-13.
- `style="..."` attributes are not CSP-gated (`style-src-attr`
  chain), and the browser-process refresh path (`window.rs`
  `refresh_frame`) and the PNG slice (`fetch_and_render`)
  keep the empty author sheet (no `<style>` collection).
  Gyre reads the attribute inside the cascade, so gating
  needs cascade plumbing rather than collection filtering.
  Both gaps → M3-64 (owns `window.rs`, `slice.rs`, the
  renderer and Gyre); this task's goal 3 was scoped, per
  its integration sketch, to collected `<style>` blocks.

Review round 1 (cross-vendor, DeepSeek via `wave.sh review`):
REQUEST CHANGES on two doc/ownership items, no code defect
found. Fixed in the round-1 commit: `docs/product-feature-map.md`
moves M3-50 to Shipped (the doc-drift audit names it, so the
same PR corrects it per AGENTS §4), the stale `docs/architecture.md`
"page stylesheets are not used" sentence now says `<style>`
blocks apply, and the two leftovers above moved to the new
M3-64. `just check` re-run green on the fixed head.

Review round 2 found that one unparseable rule discarded
its whole `<style>` block. Fixed by the per-rule splitting
above, with a regression page (`@font-face` and `@keyframes`
neighbours around a supported rule) and the reviewer's
suggested pinning cases (media comma list, non-CSS `type`
skip, meta-delivered CSP): 4 tests pass, `just check` re-run
green on the fixed head.
