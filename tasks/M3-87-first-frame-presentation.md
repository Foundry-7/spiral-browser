---
id: M3-87
title: Present the first frame before subresource settle
status: claimed
branch: task/M3-87
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on:
  - M3-86
owns:
  - crates/spiral-browser/src/window.rs
  - crates/spiral-browser/src/renderer_host.rs
  - crates/spiral-browser/src/mcp.rs
  - crates/spiral-browser/src/bin/spiral-renderer.rs
  - crates/spiral-core/src/lib.rs
  - crates/spiral-browser/tests/window_first_frame.rs
  - docs/decisions/
  - tasks/M3-87-first-frame-presentation.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test window_first_frame"
  - "just check"
---

# M3-87 — Present the first frame before subresource settle

Found live 2026-12-26 (see M3-86): on a large page the
window presents nothing until the renderer finishes the
whole load — document, scripts, stylesheets and images —
because the shell waits for the first `Frame` only after
the navigation completes in the renderer, bounded by a
hard 30-second wait (`window.rs` navigation wait). A slow
or never-settling subresource therefore hides content
the user could already read, and on Wikipedia-scale
pages the wait expires first. Browsers present first
paint as soon as parse + first layout + paint are ready
and stream the rest in.

## Goal

1. The shell presents the first frame as soon as the
   document is parsed and first layout/paint completes,
   without waiting for images and other subresources to
   settle; late subresources update the presented page
   in place (existing post-load frame path).
2. Semantics other callers rely on are preserved:
   agent/MCP navigation waits still complete only at
   `NavigateComplete` (full settle), Stop/error/crash
   handling is unchanged, and the navigation timeout now
   bounds time-to-first-frame rather than full settle.
   Any protocol-visible change is recorded in an ADR in
   `docs/decisions/` in this PR.
3. Regression test on a loopback fixture whose image
   subresource is deliberately slow: first frame presents
   before the image settles, the image appears when it
   arrives, and an agent wait still returns only after
   settle.

## Integration sketch

Current shape (verified against the code): the renderer
loop awaits `serve_navigation` inline
(`spiral-renderer.rs`), so it cannot push a late frame
after first paint today; `send_view_frame` is
request-driven (Scroll/Resize/Find only). On the browser
side, `host_command_loop` (`window.rs`) reads renderer
messages only inside a pending request, and `mcp.rs`
`drive_to_report` returns on the first `Frame`, treats a
bare `NavigateComplete` as failure, and drains the
trailing completion with a 1s timeout — it does not wait
for completion today. Grant completion lives in
`renderer_host.rs` and must stay tied to
`NavigateComplete`, not to first frame.

Required design (this task, ADR in `docs/decisions/` in
this PR): the renderer sends an early `Frame` after
first layout/paint, keeps loading subresources, and
finishes with `NavigateComplete`; any later repaint is
either pushed as a generation-tagged `Frame` (the M3-53
tagging exists) or re-requested by the browser
(`send_view_frame` on the next user-driven repaint with
arrived images). Browser waits match late
`Frame`/`NavigateComplete` messages by generation/tag so
an unsolicited completion can never be consumed by the
next navigation/scroll/find wait, and grant completion
fires at `NavigateComplete` only. `drive_to_report`
(`mcp.rs`, now in `owns:`) is updated to await
`NavigateComplete` after the early `Frame` (bare
completion stops being an automatic failure only where
an early frame preceded it). Boundary crossed: renderer
→ browser IPC timing/ordering only — no new message
shapes unless the ADR records one; the browser still
trusts no renderer content beyond the existing frame
contract.

## Reachability

`main.rs --window` → navigation → first frame painted
while subresources stream → settled page. Covered by
`window_first_frame.rs` through the user-driven window
path (the §4.4 behavioural check), not only unit level.

## Result

_Not started._
