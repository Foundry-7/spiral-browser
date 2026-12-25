---
id: M3-76
title: Renderer lifetime follow-ups from the M3-60 bot review
status: todo
branch:
agent:
depends_on:
  - M3-60
owns:
  - crates/spiral-browser/src/window.rs
  - crates/spiral-browser/src/renderer_host.rs
  - crates/spiral-browser/src/mcp.rs
  - crates/spiral-browser/tests/renderer_lifetime.rs
  - docs/product-feature-map.md
  - tasks/M3-76-renderer-lifetime-followups.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test renderer_lifetime"
  - "just check"
---

# M3-76 — Renderer lifetime follow-ups from the M3-60 bot review

Ticketed at the I-9 wave closeout from spiral-bot's
non-blocking findings on PR #174's final head (the PR body
recorded the Escape item as a known problem; AGENTS.md
§4.5: a leftover is a task). Each item is small and inside
M3-60's old `owns:` surface.

## Goal

1. **Escape stops a focused-field form submission.** In the
   window Escape arm, `navigation_in_flight` is checked
   before `field_focused`: Enter on a hung form keeps the
   field focused, so Escape currently blurs (a no-op while
   submitting) instead of stopping. Test: Escape after
   Enter on a hung form stops the load.
2. **A successful spawn clears its crash record.** When
   `ensure_inner` prunes a dead renderer and the new spawn
   for that site then succeeds, drop the site from
   `recently_died` before the `Ok` frame is posted, so
   `notify_if_presented_crashed` cannot cover the good page
   with the crash page in the same tick window.
3. **The agent worker drains dead-renderer notices.** The
   `mcp.rs` tick reaps/prunes but never calls
   `take_dead_renderers()`; drain it (discarding is fine —
   no window consumes agent-path notices) so the list
   cannot grow unbounded over a long session.
4. Clean up the two nits if touched anyway: the no-op
   `let _ = RendererFailureKind::ProcessStopped;` in
   `typed_failure_classification_distinguishes_cap_from_crash`,
   and narrow the spawn-cancel window the reviewer noted
   (a child returned after the drop guard set `cancelled`
   is dropped without kill/wait) if a bounded fix exists.

## Reachability

`main.rs --window` → Escape/Stop handling in `window.rs`,
`RendererHost` spawn/prune in `renderer_host.rs`, agent
tick in `mcp.rs`. `renderer_lifetime.rs` grows per item:
Escape-after-Enter stops the submission, prune-then-succeed
presents the new page (no crash cover), and a long agent
session leaves `recently_died` empty after ticks.

## Result

_Not started._
