# ADR 0050 — First frame before subresource settle

- **Date:** 2026-12-29
- **Status:** Accepted (implemented on branch `task/M3-87` for owner review; not yet merged)
- **Task:** M3-87
- **Builds on:** ADR 0039 (renderer socket broker),
  ADR 0044 (one subresource loader), M3-53 (generation-tagged
  view frames), M3-86 (large-page renderer profile)

## Context

Until M3-87 a navigation produced exactly one `Frame`,
sent only after the document, its scripts, its stylesheets
and every image had settled, immediately followed by
`NavigateComplete`. On a page with a slow image the shell
therefore presented nothing for the whole load, and on a
page large enough that the load outran the shell's
30-second navigation wait it presented an error instead of
the page the user could already have read (found live in
M3-86). Browsers instead present first paint as soon as
parse, first layout and first paint are ready — stylesheets
in the document are render-blocking there, images are not —
and update the presented page in place as late
subresources arrive.

Two other consumers rely on the old ordering and must keep
their semantics:

- The agent/MCP navigation wait (`drive_to_report` in the
  browser) reports a page only once the renderer has fully
  settled; agents must not act on half-loaded state.
- The socket broker's navigation grant for a tab (opened in
  `RendererHost` when a navigation is sent) completes on
  `NavigateComplete`. Subresource dials ride that grant, so
  completing it at first paint would cut off the very image
  loads first paint is meant to precede.

## Decision

1. **Two frames, one completion, no new message shapes.**
   For a navigation whose images decode to anything, the
   renderer sends an early `Frame` after first layout/paint
   (stylesheets loaded, no images), then loads images
   through the existing subresource loader, then a settled
   `Frame`, then `NavigateComplete`. When no image decodes
   (the common case) only the first `Frame` is sent, so
   imageless pages render exactly once as before. The
   message shapes are unchanged; the *ordering* changes —
   a navigation may now carry two `Frame` messages before
   its `NavigateComplete` — so the protocol version bumps
   to 14 and a version-13 peer is refused at handshake
   rather than misreading the second frame as a view reply.
2. **The window presents the early frame; the host worker
   still owns the exchange until settle.** The shell's host
   worker posts the early and settled frames to the shell
   under generation-tagged channel tags (the M3-53 tagging
   scheme, new bits for first-frame and settled frames) as
   each arrives, but keeps awaiting the same navigation
   until its `NavigateComplete`. The shell adopts the early
   frame as the navigation (chrome, history, scroll facts)
   while keeping the navigation marked in flight, adopts
   the settled frame as a repaint of the presented page,
   and clears the in-flight state on the navigation's own
   result. A late frame or completion therefore can never
   be consumed by the next navigation, scroll or find wait:
   the single-threaded worker reads renderer messages only
   inside the exchange that owns them, and the shell drops
   tagged frames whose generation no longer matches the
   pending navigation.
3. **Timeouts bound time-to-first-frame.** The window's
   30-second navigation timeout now bounds the wait for the
   first frame (per redirect hop, as before). Waiting for
   settle after a first frame has a separate 30-second
   bound; on expiry of either bound the worker stops the
   tab's renderer so no stray message can outlive the
   exchange — after a first frame it keeps the
   already-presented frame and logs the abandonment. The
   bounds are per phase, never nested: a link click's
   answer wait carries its own bound, and once the
   renderer asks to navigate, the navigation's first-frame
   and settle bounds own the rest of that drive, so no
   outer timeout can cut a settling click navigation off
   and leave its renderer sending into the next exchange.
   A frame kept after a settle timeout has no renderer
   attached: the worker clears its site record for the
   page, and later scroll/resize requests are benign
   no-ops that keep the presented page rather than
   replacing it with a failure page. In
   practice settle is also bounded by the loader's
   per-page subresource budget (ADR 0044).
4. **Agent waits still complete only at settle.** The MCP
   drive records each frame it sees and returns only on
   the `NavigateComplete` that follows the last frame; a
   bare completion before any frame remains the failure
   answer, and a completion after a frame is success. The
   same phase rule applies in the window host worker.
5. **Grant completion stays at `NavigateComplete`.**
   `RendererHost::next_message` already completes a tab's
   navigation grant on `NavigateComplete` (and on a
   cross-site `NavigationRedirect`) and on nothing else;
   early and settled `Frame` messages do not touch it, so
   image loads after first paint keep riding the grant.
6. **Failure after first paint does not roll back.**
   Rollback to the previously presented page (and the bare
   completion that reports it) applies only before the
   first frame is sent. A settled repaint that fails after
   the early frame was presented is logged and the
   navigation completes with the first frame presented;
   the DOM the renderer holds is the new page either way.

## Consequences

- A slow or never-settling image no longer hides a page
  the user could already read, and the shell's hard
  navigation timeout no longer expires on a large page
  whose first paint landed long before its subresources
  settled.
- Pages with images paint twice (first paint, then the
  settled repaint). The repaint is skipped when no image
  decoded, so imageless pages keep the single render.
- While a page settles, the shell still shows the load as
  in flight (Stop remains available, a second navigation
  is still refused) even though its content is presented;
  host-worker commands queue behind the settle in the
  worker, exactly as renderer IPC already queued behind
  the inline navigation in the renderer process.

## Wiring

M3-87 (`spiral-renderer` two-phase navigation paint,
`window.rs` host-worker early/settled posting and shell
adoption, `mcp.rs` settle-aware `drive_to_report`, IPC
protocol version 14 in `spiral-core`); behavioural proof
in `crates/spiral-browser/tests/window_first_frame.rs`.
