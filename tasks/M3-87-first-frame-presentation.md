---
id: M3-87
title: Present the first frame before subresource settle
status: done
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

`main.rs --window` → `ShellApp::navigate_to` → host worker
(`window.rs`) `drive_navigation`/`drive_click`/
`drive_form_submit` → `RendererHost` IPC → `spiral-renderer`
`serve_navigation`/`present_adopted_page` sends the early
`Frame` after first paint; the host worker posts it to the
shell under a generation-tagged early tag and the shell
presents it while the renderer settles images and sends the
settled `Frame` + `NavigateComplete`. Agent/MCP path:
`AgentPageSession::navigate` → `drive_to_report` (`mcp.rs`)
records frames and returns only at `NavigateComplete`.
Covered by `window_first_frame.rs` through the user-driven
window path and the agent session (the §4.4 behavioural
check), not only unit level.

## Result

Implemented the two-phase navigation paint of ADR 0050
(`docs/decisions/0050-first-frame-before-subresource-settle.md`,
indexed in `docs/decisions/README.md`):

- `spiral-renderer.rs`: `serve_navigation` and
  `present_adopted_page` now load stylesheets, render and
  send an early `Frame` with no images, then load images
  through the same per-page loader and send a settled
  `Frame` when anything decoded, then `NavigateComplete`.
  Imageless pages send exactly one frame as before.
  Rollback applies only before the first frame; a failed
  settled repaint is logged and completes with the first
  frame presented.
- `window.rs`: the host worker keeps owning each navigation
  until `NavigateComplete` but posts the early frame
  (`EARLY_TAG | generation`) and settled repaint
  (`SETTLED_TAG | generation`) to the shell as they arrive.
  The shell adopts the early frame as the navigation
  (history/chrome) while staying in flight, adopts the
  settled frame as a repaint, and clears in-flight on the
  navigation result, which repaints without a second
  history entry. Frames posted from inside the waits carry
  the browser-recorded initiator/requested URL, since the
  shell records history from the early adoption and a
  click's initiator exists only worker-side. The 30s
  timeout bounds time-to-first-frame per hop; a separate
  30s bound covers settle, and expiry of either stops the
  tab's renderer so no stray message outlives the exchange
  (keeping the presented frame after a first frame).
  Stop/LeavePage interruption, crash handling and the
  click/form paths go through the same waits.
- `mcp.rs`: `drive_to_report` records early/settled frames
  and returns only on the following `NavigateComplete`
  (bare completion before any frame remains the failure
  answer), with separate first-frame/settle bounds and the
  renderer stopped on timeout.
- `renderer_host.rs`: doc note only — grant completion in
  `next_message` was already tied to `NavigateComplete`/
  `NavigationRedirect` and stays so; early frames never
  complete a grant, so late image loads keep riding it.
- `spiral-core/src/lib.rs`: protocol version 13 → 14
  (ordering change only, no new shapes), with `Frame`/
  `NavigateComplete` docs recording the two-frame shape.
- `crates/spiral-browser/tests/window_first_frame.rs`
  (new): loopback server whose `/slow.png` response is
  held on a test gate. The window test asserts the page
  (title adopted, heading drawn, no image pixels) presents
  while the image load is in flight, the image appears at
  settle, and a following navigation plus scroll repaint
  land cleanly (no leaked late messages). The agent test
  asserts `AgentPageSession::navigate` is still pending
  while the gate holds the image and completes after
  release, with the settled page snapshot reading back.
- `CHANGELOG.md`: Unreleased/Added entry.

Commands run, with outcomes:

- `bash scripts/doctor.sh` — healthy.
- `cargo test -p spiral-browser --test window_first_frame`
  — first run: agent test passed, window test failed its
  final scroll-offset assertion (fixture page too short
  for the 600px scroll; clamped to 460). Fixed the fixture
  to 40 bands; re-run: **2 passed**.
- `cargo check -p spiral-browser -p spiral-core` — clean.
- `just check` — first run failed clippy
  (`too_many_arguments` on the two widened window drives;
  `#[allow]` added, matching `serve_navigation`) and two
  test lints in the new test file (both fixed).
  Second run failed two `renderer_lifetime` tests
  (`reload_after_crash/stopping_click_preserves_history_and_initiator`):
  the early-adoption clone carried no initiator, so the
  history entry lost the cross-site initiator and
  `SameSite=Strict` cookies were sent on back/reload.
  Fixed by stamping the browser-recorded
  initiator/requested URL on frames posted from inside
  the waits (including the POST wait), restoring
  `pending_initiator` from the recorded history entry on
  the crash-after-first-frame path, and showing the
  failure page when a click navigation crashes after
  first paint. Third run: **ALL GREEN** (fmt, clippy,
  full workspace tests, build, orphan-exports and
  doc-drift audits).
- After a review-hardening pass (stop the renderer on
  first-frame timeout too, in the window, POST and agent
  drives): `cargo test -p spiral-browser --test
  window_first_frame --test renderer_lifetime --test
  agent_session_isolation --test window_scroll --test
  page_images` — all suites passed; then the accept
  commands below were re-run in full.

Acceptance:

- `cargo test -p spiral-browser --test window_first_frame`
  — 2 passed.
- `just check` — ALL GREEN (see above; re-run after the
  final hardening pass before hand-in).

Review fix round (PR #209, REQUEST CHANGES):

- Issue 1 (click timeout preemption): `drive_click` no
  longer wraps its whole wait in one 30s timeout.
  Phase 1 awaits only the click's answer under the
  click-answer bound; a phase-1 timeout stops the tab's
  renderer, clears `last_site`, and answers the miss, so
  no late answer can be read by the next exchange.
  Phase 2 (the navigation the click started) runs outside
  that bound under `await_navigation_frame`'s own
  first-frame/settle bounds, exactly as a typed
  navigation. Per-phase bounds are now
  `NavigationTimeouts` on `WindowConfig` (production
  default 30s each; tests shorten them per shell),
  threaded through `drive_navigation`, `drive_click`,
  the form-POST wait in `drive_form_submit`, and
  `await_navigation_frame`.
- Issue 2 (kept frame replaced on scroll/resize):
  settle and first-frame timeouts in
  `await_navigation_frame` and the form-POST wait now
  clear `last_site` when they stop the renderer, and the
  host loop's Navigate/Click/Field completion arms clear
  both `last_site` and the worker's `presented_url`
  whenever a completed drive leaves no site attached.
  Scroll/Resize against no attached renderer now reply
  with a benign `NoMatch` ("no page to repaint"), and the
  shell's view-tag handling treats that as a no-op that
  keeps the presented page instead of showing a failure
  page. Pump/hover/find/click against the absent
  renderer already degraded to no-ops and still do.
- Nit: the test file cites ADR 0050 (was 0049); ADR 0050
  point 3 now records the per-phase bounds and the
  kept-frame view no-op.
- New loopback regressions in `window_first_frame.rs`,
  driven through shortened `NavigationTimeouts`:
  `click_navigation_settle_outlives_the_click_answer_bound`
  (click-answer 1.5s expires mid-settle; navigation stays
  in flight, settles on release, renderer alive for a
  following scroll) and
  `scroll_after_a_settle_timeout_keeps_the_presented_frame`
  (1s settle bound abandons the gated image; following
  scroll and resize keep the presented frame, and a fresh
  navigation lands cleanly).

Commands run in the fix round, with outcomes:

- `bash scripts/doctor.sh` — healthy.
- `cargo fmt --all` — clean (after one missing-semicolon
  fix in the restructured click loop).
- `cargo check -p spiral-browser -p spiral-core` — clean.
- `cargo test -p spiral-browser --test window_first_frame`
  — **4 passed** (the original two plus the two review
  regressions).
- `cargo test -p spiral-browser --test window_links`
  — 15 passed, 1 ignored.
- `cargo test -p spiral-browser --test renderer_lifetime`
  — 14 passed.
- `cargo test -p spiral-browser --test window_scroll
  --test window_forms --test retained_event_loop`
  — 12 passed/1 ignored, 11 passed/1 ignored,
  6 passed.
- `just check` — first run failed clippy
  (`too_many_arguments` on the widened `drive_navigation`
  and `drive_form_submit`; matching `#[allow]`s added).
  Second run reached the audits with all tests passing
  but was cut off by the tool's 120s limit; re-run with a
  larger allowance: **ALL GREEN** (fmt, clippy, full
  workspace tests, build, orphan-exports and doc-drift
  audits).

Acceptance after the fix round:

- `cargo test -p spiral-browser --test window_first_frame`
  — 4 passed.
- `just check` — ALL GREEN (see above).

Decisions beyond the sketch: no new IPC shapes (protocol
v14 records the ordering change); stylesheets stay
render-blocking before first paint, as in browsers, while
images settle after it; a settle timeout keeps the
presented frame and stops the renderer instead of failing
the navigation. Leftovers: none new. Host-worker commands
made during settle queue behind it in the sequential
worker, exactly as renderer IPC already queued behind the
inline navigation before this task; that pre-existing
ordering is unchanged and no task is raised for it here.
