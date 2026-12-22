---
id: M3-24
title: Page script execution in the renderer
status: claimed
branch: task/M3-24
agent: opencode/muse-ember-1.1
depends_on:
  - M3-19
owns:
  - crates/spiral-vortex/
  - crates/spiral-dom/
  - crates/spiral-browser/src/bin/spiral-renderer.rs
  - crates/spiral-browser/tests/page_script.rs
  - crates/spiral-browser/Cargo.toml
  - Cargo.lock
  - tasks/M3-24-page-script-execution.md
  - docs/decisions/
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test page_script"
  - "just check"
---

# M3-24 — Page script execution in the renderer

Integration wave I-4 (ADR 0033; audit finding D9). The unmet M2
exit criterion "JS-driven pages render" (gates/M2.md). Vortex has a
tree-walker and bytecode VM, DOM collections and reflection, but
`spiral-browser` never invokes it; PR #110 (parked) built workers
and service workers on a seam no page script can reach.

## Goal

In the renderer (after M3-19), classic `<script>` elements (inline
and same-origin external, fetched through the renderer's client)
run in document order during parsing, with `document`/`window`
bindings over the renderer's DOM sufficient for: element lookup,
text and attribute mutation, element creation/insertion, `load`/
`DOMContentLoaded`, and timers (bring the timer work from PR #110
across rather than rewriting it). Mutations re-run style and layout
and the new frame goes back to the shell. CSP inline/eval checks
(deferred from M3-22) apply here.

## Integration sketch

Shell navigate → renderer `Navigate` → fetch → parse (script
elements queued) → Vortex execution per script against DOM
bindings → layout → paint → IPC `Frame`. Boundary: page script is
untrusted input to the engine; it runs only inside the renderer.

## Reachability

As the integration sketch. `page_script.rs` loads a loopback page
whose inline script inserts a heading and whose timer changes its
text; the frame the shell receives shows the final text (pixel or
display-list assertion), and a CSP `script-src 'none'` page shows
the original.

## Result

_Not started._
