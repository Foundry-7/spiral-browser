---
id: M3-77
title: Form POST redirect swaps and cumulative hop budget
status: todo
branch:
agent:
depends_on:
  - M3-37
owns:
  - crates/spiral-browser/src/bin/spiral-renderer.rs
  - crates/spiral-browser/src/window.rs
  - crates/spiral-browser/src/mcp.rs
  - crates/spiral-core/src/lib.rs
  - crates/spiral-browser/tests/renderer_process_swap.rs
  - crates/spiral-browser/tests/cookie_store.rs
  - docs/product-feature-map.md
  - tasks/M3-77-form-post-redirect-swaps.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test renderer_process_swap"
  - "cargo test -p spiral-browser --test cookie_store"
  - "just check"
---

# M3-77 — Form POST redirect swaps and cumulative hop budget

Ticketed at the I-9 wave closeout from spiral-bot's review
of PR #178's final head. M3-37 closed the GET/navigation
redirect swap, the initiator-laundering hole and the
cumulative GET hop budget; its two POST paths were missed:

1. Agent `submit_form` POST redirects still fetch and
   commit the destination body in the origin renderer
   (`spiral-renderer.rs` form-POST loop reached from
   `mcp.rs` `AgentPageSession::submit_form`), so a
   cross-site POST redirect lands in the wrong process —
   the exact defect M3-37 removed for navigations.
2. Window form-POST same-site redirect hops are counted
   only locally (up to five per renderer leg) and
   `FormRedirect` carries no hop count, so a mixed
   same/cross-site POST chain can exceed the cumulative
   5-redirect budget M3-37 goal 6 requires on every
   307/308 replay leg as well.

## Goal

1. Agent `submit_form` cross-site redirect hops hand back
   to the browser and re-drive in the destination site's
   renderer like window POSTs and navigations; the origin
   renderer never receives the destination body.
2. `FormRedirect` carries the cumulative hop count (as
   `NavigationRedirect` now does); the browser adds each
   leg's same-site hops before computing the remaining
   budget, so the 5-redirect limit is cumulative across
   renderer moves for POST chains too.
3. Test gaps from the same review: strengthen the
   `cookie_store.rs` forged-redirect test and the
   `renderer_process_swap.rs` LNA test per the review notes
   on #178 (exact assertions in the PR comments).

## Integration sketch

`window_post_loop` (renderer) → `FormRedirect { hops }`
over IPC (`crates/spiral-core`) → `drive_form_submit`
(window) / `drive_to_report` (`mcp.rs` agent path) adds
hops, checks the cumulative budget browser-side, and
re-drives in the destination renderer — the M3-37 GET
shape (`NavigateWithRedirects`) applied to POSTs. Trust
boundary unchanged from M3-37: the reported target only
navigates the destination's own renderer under
browser-derived spawn/target records.

## Reachability

`main.rs --window` form POST and MCP `submit_form` →
cross-site 3xx → browser counts the hop → destination
renderer commits. `renderer_process_swap.rs` covers: agent
form-POST swap (origin never sees destination body),
window form-POST mixed chain refused past 5 cumulative
hops, and 307/308 replay legs counted across swaps.

## Result

_Not started._
