---
id: M3-71
title: Retained post-first-paint event loop across frames
status: done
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

`main.rs --window` → `ShellApp` (window.rs) presents a
remote page → `about_to_wait` drives
`ShellApp::pump_retained_loop` →
`HostCommand::Pump` on the host worker →
`BrowserToRenderer::Pump` (protocol v13) over IPC →
renderer `RendererSession::pump_retained` fires due
timers under `PAGE_EXEC_BUDGET`, repaints as a view
`Frame`, and the worker forwards it on the frame channel
as `PUMP_GENERATION` → `poll_frames` adopts it. That
adoption is URL-guarded but not gated on
`navigation_in_flight`, so a pump queued just before a
click exchange still presents its repaint (the pump frame
lands ahead of the click result while the click holds the
flag); a pump frame for a superseded page is dropped by
the URL guard.
Window clicks: `ShellApp::click_at` (FieldClick for
controls, else Click) → renderer
`dispatch_click_listeners` runs document/window click
listeners under deadline, then drains queued microtasks
at its checkpoint; its repaint frame is forwarded by
`drive_click` under the separate `CLICK_REPAINT_GENERATION`
frame tag, so `poll_frames` adopts it during the click
exchange (which still holds `navigation_in_flight`)
instead of dropping it as a stale pump reply.
`retained_event_loop.rs` covers: a post-paint `setTimeout`
fires and mutates the presented frame, a click listener
registered after load runs on a window click and its
mutation reaches the presented frame pixels, a microtask
queued by a post-paint click listener runs and repaints
the presented frame, navigation
retires the old loop, and an infinite post-paint timer is
budget-aborted without wedging the window.

## Result

Delivered: the renderer retains the adopted page's
`Vortex`, shared DOM arena, listener registry and
document/window values in `RendererSession::page_runtime`
(`RetainedRuntime`) after first paint, instead of
discarding them at the load-time adopt. Adoption replaces
the runtime wholesale (`run_page_scripts` clears it first,
then installs the new page's), so a new document retires
the old loop — timers and listeners die with the dropped
interpreter/registry. A renderer stop ends the session
with the process; the shell's pump guard never sends to a
gone page (no `last_site` → no exchange), and a crashed
presented renderer still surfaces via the existing M3-60
crash notice, never a hung window.

- **Pumps**: `BrowserToRenderer::Pump` (protocol v13, see
  below) runs one `pump_retained` step: session DOM synced
  into the retained arena, due timers + microtasks fired
  under a fresh per-step deadline (`PAGE_EXEC_BUDGET`, the
  M3-45 per-callback rule generalised — this is the pump
  the load-phase `pump_page_timers` stages were a subset
  of), arena synced back, repaint-if-changed as a view
  frame, else a bare `NavigateComplete` so the exchange
  resolves at once. The shell drives at most one
  outstanding pump (`pump_outstanding`), from
  `about_to_wait` while a remote page is presented (50 ms
  wake cadence, the loop's existing polling pattern) and
  from `ShellApp::pump_retained_loop` for headless tests.
  The beat replies ride the frame channel as
  `PUMP_GENERATION` and are adopted only for the page
  still presented, like find repaints.
- **Clicks**: the renderer's `Click` handler runs
  `dispatch_click_listeners` before the link hit-test:
  bubble from the deepest node at the point through its
  ancestors to `document` and `window`, each listener
  under `PAGE_EXEC_BUDGET`. A repaint frame ahead of the
  link answer is forwarded by `drive_click` as a pump
  repaint instead of being dropped. Element-target
  listeners do not run yet — Vortex's live-node builder is
  crate-private, so the hit node's wrapper cannot be
  built from the renderer: leftover **M3-91** owns
  exposing it and dispatching on elements (and on the
  `FieldClick` control path).
- **Adopt change**: `navigate_inner` / `adopt_post_response`
  now clone the scripted arena into the session instead of
  draining it empty — the retained bindings keep the same
  arena across frames, re-synced around every pump and
  dispatch (node ids preserved by the clone). A scriptless
  page installs no runtime (`page_runtime = None`), so
  pumps are silent no-ops there.
- **Protocol**: v13 adds `BrowserToRenderer::Pump` only;
  a v12 renderer would drop it, so the handshake refuses
  it (ADR note = this paragraph, per the integration
  sketch). No new renderer→browser claims; the browser
  alone decides when frames pump.

Commands run (all in this worktree):

- `cargo test -p spiral-browser --test retained_event_loop`
  — first run FAILED (4/4): the load-time adopt drained the
  shared arena, so retained callbacks found an empty
  document (`getElementById` null). Fixed by the
  clone-not-drain adopt plus arena re-sync around pumps.
  Second run: 2 passed, 2 failed — a test-side race
  (find sees the mutation before the repaint is adopted;
  fixed by polling for the pixels) and a test-side pump
  bug (`sent_at` never reset, so only one pump was ever
  sent; fixed by calling `pump_retained_loop` every
  iteration, which is a no-op while one is outstanding).
  Third run: **4 passed, 0 failed** (12.07s): post-paint
  timer mutates the presented frame (pixel-equal to the
  locally rendered mutated page), post-load-registered
  click listener runs on a window click, navigation
  retires the interval, infinite post-paint timer
  budget-aborts and the shell still navigates.
- `cargo test -p spiral-browser --test page_script delayed_runaway`
  — passed during debugging (load-phase abort unchanged).
- `cargo fmt --all` — clean after edits.
- `just check` — **ALL GREEN** (fmt, clippy `-D warnings`,
  full workspace tests incl. the neighbouring
  `page_script`/`window_links`/`window_forms` suites,
  orphan-exports and doc-drift audits).

Behaviour notes / costs, accepted for this slice:

- While a remote page is presented the shell issues a
  pump whenever none is outstanding (the 50 ms
  `about_to_wait` cadence): an idle page with no timers
  costs ~20 local IPC round trips per second. A
  `next_timer_in`-driven wake schedule would need the
  renderer to report its next deadline; not built here.
- `FieldClick` (controls) does not dispatch click
  listeners yet; only the plain `Click` path does
  (M3-91 goal 3).

Leftovers: element-target listener dispatch and
control-path click dispatch → **M3-91** (created in this
PR).

Fix round (review of head `2028f08`, REQUEST CHANGES with
two blockers):

- **Click repaints dropped during the click exchange**
  (`window.rs`): `click_at` holds `navigation_in_flight`
  for the whole `HostCommand::Click` exchange, and the
  listener repaint forwarded by `drive_click` rode
  `PUMP_GENERATION`, whose adoption branch required the
  flag clear — so `poll_frames` discarded it and no later
  pump recovered the paint (the mutation had already
  synced renderer-side, so a pump ran nothing). Fix:
  click repaints now ride a separate
  `CLICK_REPAINT_GENERATION` tag; `poll_frames` adopts
  them for the page still presented (URL guard) during
  the exchange, without clearing `pump_outstanding`.
  Pump replies keep the in-flight guard, so a late pump
  for a superseded page is still dropped. The click test
  now asserts the presented frame pixels equal the
  mutated page, not only `find_text`.
- **Microtask-only work discarded** (`spiral-renderer.rs`):
  `Vortex::pump` drains microtasks but reports only timer
  firings, so a microtask-only pump returned idle, never
  synced the arena back, and the next pump overwrote the
  retained arena with the stale session DOM. Fix:
  `pump_retained` fingerprints the rendered tree
  (`dom_fingerprint`; `Dom` has no `PartialEq` and the
  fingerprint covers the rendered tree) before the pump
  and syncs back whenever timers ran, the pump errored,
  or the fingerprint changed — microtask-only mutations
  now repaint and survive. `dispatch_click_listeners`
  also drains queued microtasks at its post-dispatch
  checkpoint (one bounded pump) and syncs back on any
  DOM change. New test:
  `click_queued_microtask_mutates_the_presented_frame`.
- Suggestions also addressed: a click in empty viewport
  space (no hit node) still dispatches to
  `document`/`window` listeners instead of returning
  early; the pump error path's dead-renderer reap is
  documented at the site (`notify_if_presented_crashed`
  drains the host's dead list; the periodic prune removes
  the handle) — behaviour was already correct there, so
  no change beyond the comment.

Commands run in this fix round (all in this worktree,
each as its own call):

- `bash scripts/doctor.sh` — healthy.
- `cargo fmt --all` — clean (run after edits; one
  compile error in the first fingerprint draft —
  `Descendants` yields `(NodeId, depth)` pairs — fixed
  before the test run below).
- `cargo test -p spiral-browser --test retained_event_loop`
  — **5 passed, 0 failed** (12.00s): the four original
  tests (click test now pixel-asserting) plus the new
  microtask test.
- `just check` — **ALL GREEN** (fmt, clippy, full
  workspace tests, build, orphan-exports and doc-drift
  audits).

Fix round (review of head `c311485`, REQUEST CHANGES with
one blocker):

- **Pump repaint dropped during a click exchange**
  (`window.rs`): a pump queued just before a click is
  finished first by the single-threaded host worker while
  `click_at`'s field probe blocks the shell thread, so its
  mutated frame is posted ahead of the click result — but
  `poll_frames` required `!navigation_in_flight` for
  `PUMP_GENERATION`, and the click exchange held that flag
  until its own (miss) result was processed next in the
  drain, so the pump frame was discarded. No later pump
  recovered the paint: the renderer had already synced the
  mutated DOM back, so later pumps ran nothing. Fix: pump
  adoption now uses the same URL-guarded adoption as click
  repaints (`kind == Remote`, no failure page, frame URL
  equals the presented page's URL) with no in-flight gate;
  `pump_outstanding` is still cleared unconditionally
  first. A pump frame for a superseded page is still
  dropped (URL guard once the new page is presented), and
  the worker posts replies in command order, so an older
  pump frame is never queued behind the newer page's
  frame. New regression test:
  `pump_repaint_landing_during_a_click_miss_reaches_the_presented_frame`
  — it lets the late timer become due with no pumps driven,
  queues one pump, immediately clicks a non-interactive
  miss, then polls (sending no further pumps) until the
  presented pixels show the timer mutation; the test
  asserts find also sees the mutation, so the paint can
  only have arrived via the pump frame posted during the
  click exchange.
- Suggestions also addressed: navigation/POST rollback in
  `spiral-renderer.rs` now clears `page_runtime` (both
  `serve_navigation` failure blocks and both
  `WindowSubmitPost` rollback branches) — the previous
  page's runtime was dropped when the new document's
  scripts ran and cannot be restored, so the rolled-back
  page keeps no retained runtime for a pump to sync into;
  and the host worker's `Pump` error arm now clears
  `last_site` when `site_for_tab` is `None`, after the
  crash check has matched a dead site if it can (the
  Scroll/Resize parity the review noted). Element-target
  listener dispatch is unchanged and remains **M3-91**.

Commands run in this second fix round (all in this
worktree, each as its own call):

- `bash scripts/doctor.sh` — healthy.
- `cargo test -p spiral-browser --test retained_event_loop pump_repaint_landing_during_a_click_miss_reaches_the_presented_frame`
  — before the fix: **FAILED** (1 failed, 14.14s: find saw
  the mutation, presented pixels never showed it within
  the poll-only deadline), confirming the regression test
  catches the blocker.
- `cargo fmt --all` — clean (run after the edits).
- `cargo test -p spiral-browser --test retained_event_loop pump_repaint_landing_during_a_click_miss_reaches_the_presented_frame`
  — after the fix: **1 passed** (4.17s).
- `cargo test -p spiral-browser --test retained_event_loop`
  — **6 passed, 0 failed** (11.97s).
- `just check` — **ALL GREEN** (fmt, clippy, full
  workspace tests, build, orphan-exports and doc-drift
  audits).

