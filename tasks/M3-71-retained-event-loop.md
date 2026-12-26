---
id: M3-71
title: Retained post-first-paint event loop across frames
status: claimed
branch: task/M3-71
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on:
  - M3-45
owns:
  - crates/spiral-browser/src/window.rs
  - crates/spiral-core/src/lib.rs
  - crates/spiral-browser/src/bin/spiral-renderer.rs
  - crates/spiral-browser/tests/retained_event_loop.rs
  - docs/product-feature-map.md
  - tasks/M3-71-retained-event-loop.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test retained_event_loop"
  - "just check"
---

# M3-71 — Retained post-first-paint event loop across frames

M3-45's Result records this leftover: page scripts run at
first paint (parser-inserted, deferred/module, dynamic
insertions and timer pumps during the load), but the
renderer does not retain a live event loop across frames —
post-first-paint page listeners and timers needing the
window's frame cycle have no loop to run on. M3-60 (crash
recovery) does not own this; M3-46's Speedometer run needs
it (its `depends_on` named M3-45's retained loop).

## Goal

1. After first paint, the renderer retains the page's
   `Vortex` and DOM and pumps its event loop across frames:
   timers fire after presentation, and registered page
   event listeners run when their events arrive.
2. The loop's lifetime is bound to the presented page:
   adopting a new document retires the old loop (timers
   cleared, listeners dropped with the document), and a
   renderer stop/crash ends it without hanging the window.
3. The runaway budget still applies: every callback pumped
   by the retained loop runs under the execution deadline
   (the M3-45 timer-pump rule generalised, not per-site
   ad hoc).

## Integration sketch

`spiral-renderer.rs` keeps the admitted document's
`Vortex` after first paint; the window's frame loop drives
retained-loop pumps over the existing IPC (`BrowserToRenderer`
input already reaches the renderer for clicks/keys/forms).
Any new message crosses renderer → browser IPC first
(`crates/spiral-core` contract, protocol version bumped
with an ADR note in the Result): the browser decides when
frames pump, the renderer never self-schedules network or
timers outside the browser's frame cadence. Trust boundary:
page JS runs only inside the already-sandboxed renderer,
deadline-bounded per callback; the browser gains no new
renderer claim to trust.

## Reachability

`main.rs --window` → presented page → renderer retained
loop pumps timers/listeners between frames.
`retained_event_loop.rs` covers: a post-paint `setTimeout`
fires and mutates the presented frame, a click listener
registered after load runs on a window click, navigation
retires the old loop, and an infinite post-paint timer is
budget-aborted without wedging the window.

## Result

_Not started._
