---
id: M3-64
title: Gate style attributes by CSP, and page styles on every render path
status: todo
branch:
agent:
depends_on:
  - M3-50
owns:
  - crates/spiral-gyre/
  - crates/spiral-browser/src/slice.rs
  - crates/spiral-browser/src/bin/spiral-renderer.rs
  - crates/spiral-browser/src/window.rs
  - crates/spiral-browser/tests/page_styles.rs
  - tasks/M3-64-style-attr-csp-parity.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test page_styles"
  - "just check"
---

# M3-64 — Gate style attributes by CSP, and page styles on every render path

Found in M3-50's Result and its cross-vendor review round 1
(PR #159). M3-50 applies a page's `<style>` blocks, judged by
the document CSP, on the renderer path only. Two gaps stay at
that same plumbing site.

## Goal

1. `style="..."` attributes are judged by the CSP
   `style-src-attr` chain (`style-src-attr` → `style-src` →
   `default-src`, via the existing `CspFetchKind::StyleAttr`
   verdict), like `<style>` blocks are judged since M3-50.
   The renderer/slice side decides; Gyre gains the mechanism
   to suppress the inline-style tranche when the document
   policy refuses. With no document CSP, attributes apply
   exactly as today.
2. Page `<style>` collection is shared so every render path
   agrees: the browser-process refresh path (`window.rs`
   `refresh_frame`, trusted surfaces) and the PNG slice
   (`fetch_and_render`) apply the same rules as the renderer
   path, instead of an empty author sheet. A collection
   helper in `slice.rs` (with the renderer's per-block CSP
   filtering kept on its path) is the natural shape.

## Integration sketch

Renderer `navigate_inner` installs the document
`SecurityContext` before scripts run → after scripts,
`serve_navigation` (and any successor collection point)
computes style verdicts from it → Gyre's cascade consumes
the verdicts → layout and paint. Trusted browser-process
surfaces have no document CSP context, so their styles and
attributes apply unfiltered. Nothing crosses a process
boundary beyond what M3-50 already added.

## Reachability

`main.rs --window` → `ShellApp::navigate_to` → renderer
`serve_navigation` (goal 1), and browser-process
`refresh_frame` plus slice `fetch_and_render` (goal 2).
`page_styles.rs` covers both paths through real renderer
processes and the slice entry points.

## Result

_Not started._
