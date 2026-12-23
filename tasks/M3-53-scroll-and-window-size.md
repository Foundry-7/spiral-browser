---
id: M3-53
title: Scroll pages and fit them to the window
status: done
branch: task/M3-53
agent: opencode/muse-ember-1.1
depends_on:
  - M3-19
  - M3-34
owns:
  - crates/spiral-browser/src/window.rs
  - crates/spiral-browser/src/slice.rs
  - crates/spiral-browser/src/renderer_host.rs
  - crates/spiral-browser/src/bin/spiral-renderer.rs
  - crates/spiral-core/src/lib.rs
  - crates/spiral-render/
  - crates/spiral-browser/tests/window_scroll.rs
  - tasks/M3-53-scroll-and-window-size.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test window_scroll"
  - "just check"
---

# M3-53 — Scroll pages and fit them to the window

Found in the 2026-12-23 plan check. A page is laid out for a fixed
1024×768 and drawn once. Nothing scrolls, so anything below the first
screen cannot be seen. Resizing the window does not lay the page out
again, and screens with more than one pixel per point are ignored.

## Goal

1. Mouse wheel, trackpad, Page Up/Down, Space, Home, End and arrow keys
   scroll the page, within its real height.
2. Resizing lays the page out again for the new size.
3. Pages draw sharply at the display's scale factor.
4. Find-in-page scrolls to its match, and `#fragment` addresses scroll
   to their target.
5. Frame size stays bounded however tall the page is.

## Integration sketch

Window input (browser process) → `Resize` or a new scroll message over
IPC → renderer paints the visible tiles → `Frame`. Boundary: the
renderer reports the page height, so the browser clamps it. A frame may
not exceed the existing size check.

## Reachability

`main.rs --window` → `ShellApp` input handling → renderer.

## Result

Done (IPC protocol 9). The renderer now paints one
viewport slice of the laid-out page: `slice` gained
`render_dom_frame_view` (logical viewport + scroll
offset + display scale + optional fragment), which
lays out at the logical size, clamps the offset to
the computed page height, wraps the display list in
one scale/scroll transform, and bounds the device
frame by the protocol dimension/byte caps however
tall the page or large the window is. `Frame`
messages report `page_height` and the painted
`scroll_y`; the renderer session retains the page's
stylesheet/images/layout so `Scroll`, `Resize`
(now carrying the display scale), and find repaints
re-render without refetching, and a find match
scrolls into view before its `FindResult` is sent.
The shell clamps offsets against the reported page
height, sends scroll/resize commands to the host
worker (whose view frames are adopted by
`poll_renderer` alongside navigation frames), and
wires winit mouse-wheel, `Resized`/
`ScaleFactorChanged`, and Page Up/Down, Space, Home,
End and arrow keys (Normal mode only, so URL/find
typing keeps its keys). Text metrics in
`spiral-render` now scale with the transform, so 2x
frames paint glyphs at device size.

Review round 1 (cross-vendor) caught that the spawn
`Resize` arrived before any session existed (scale
never reached a fresh renderer), reused renderers
kept stale viewports, cap-shrunk frames left
background strips, trackpad pixel deltas were used
as logical pixels, and back-to-back scrolls could
regress the offset. Fixes: `--scale` spawn arg plus
pending-viewport records applied at session
creation (and `respond: false` announcements on
spawn/reuse so no stray repaint precedes a
navigation), shell-side coalescing (one view request
outstanding, latest target per kind pending),
physical→logical pixel-delta conversion, scaled
blitting to the surface, and an explicit no-frame
reply so a failed repaint cannot stall the worker.

Review round 2 (cross-vendor) tagged every view
reply with the navigation generation it was
dispatched under (find repaints get their own tag and
are adopted only for the still-presented page),
cleared pending scroll/resize targets on every page
change and failure, suppressed offset adoption while
a newer target is pending (no rewind/lost input),
kept scaled blitting to remote pages, seeded the
viewport from the real window at `resumed`, and made
Shift+Space page up. Late replies for superseded,
trusted, or failure pages are now dropped; four
integration tests cover the failure-page, trusted-page,
pending-across-navigation and triple-page-down cases.

Commands run (in this worktree, macOS):

- `cargo test -p spiral-browser --test window_scroll` —
  12 passed (1 ignored capture): wheel-equivalent
  programmatic scroll moves the visible band and
  clamps at both ends, page-down advances one
  viewport, resize relayouts to the new logical size,
  2x scale paints a device-pixel frame, `#fragment`
  opens scrolled to its target, find scrolls its
  match into view, and a 100,000px page still
  presents a viewport-sized frame. Review round 1
  additions: scale set before the first navigation
  reaches the renderer (spawn argv + pending
  viewport), resize applies across a trusted-page
  detour on a reused renderer, back-to-back scrolls
  coalesce to the final offset, and cap-shrunk
  frames scale to fill the surface (unit-tested
  blit). Review round 2 additions: a resize during
  a failing navigation leaves the failure page
  presented, a late scroll reply does not paint
  over `about:blank`, a pending scroll does not
  follow the user to a new page, and three
  page-downs with a reply adopted between the
  second and third land on the third. Screenshot
  evidence captured by the ignored
  `capture_scrolled_screenshot` test (scrolled frame
  stored outside the repo; pixel assertions above
  are the proof).
- `just check` — ALL GREEN (fmt, clippy `-D warnings`,
  workspace tests, build, orphan-exports, doc-drift),
  re-run after the doc updates below.

Leftovers (each names its owner):

- Trusted fixture/`about:` surfaces render in the
  shell's own session and do not scroll or resize
  yet → M3-54 (window links/history work in the
  same shell input paths).
- Smooth/trackpad pixel scrolling quantises through
  the same clamped offset path; momentum and
  touch gestures are not modelled → M3-54 input
  work when pointer input lands there.

Deviations recorded: `tasks/M3-54-links-and-history.md`
gained goal 7 owning the two leftovers above (review
round 1 asked for an owner — M3-54's window-input scope
is the natural home); `docs/product-feature-map.md`
shipped-cell update (the doc-drift audit names the line
when this task flips to done — permitted exception);
`crates/spiral-browser/src/event_loop.rs`,
`crates/spiral-core` tests, `crates/spiral-ipc` tests
and `crates/spiral-browser/tests/renderer_host_spawn.rs`
gained the new protocol fields (`Resize.scale`,
`Frame.page_height`/`scroll_y`) — mechanical, no
behaviour change; the task's integration sketch
proposed tile painting, delivered here as one
transform-wrapped viewport slice through the same
tile cache (retained per-session inputs make the
slice exact, and the sketch's browser-clamps /
bounded-frame requirements are met).
