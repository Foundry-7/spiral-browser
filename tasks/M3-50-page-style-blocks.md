---
id: M3-50
title: Apply the page's own `<style>` rules
status: claimed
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
`serve_navigation` → `render_dom_frame`, for every page.
`page_styles.rs` loads a loopback page and checks its pixels.

## Result

_Not started._
