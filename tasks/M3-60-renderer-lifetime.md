---
id: M3-60
title: Close unused page processes and recover from crashes
status: done
branch: task/M3-60
agent: antigravity-cli/gemini-4-hydrogen-medium
depends_on:
  - M3-19
  - M3-27
owns:
  - crates/spiral-browser/src/renderer_host.rs
  - crates/spiral-browser/src/window.rs
  - crates/spiral-browser/src/mcp.rs
  - crates/spiral-browser/src/broker.rs
  - crates/spiral-browser/tests/renderer_lifetime.rs
  - tasks/M3-60-renderer-lifetime.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test renderer_lifetime"
  - "just check"
---

# M3-60 — Close unused page processes and recover from crashes

Found in the 2026-12-23 plan check, by reading the code. When a tab
moves to another site, `attach_tab` revokes the old renderer's network
grants but leaves its process running. Neither the window nor the agent
session calls `close_tab`, so each site visited adds a process until the
browser exits.

## Goal

1. Reproduce: visit several sites and count the processes.
2. A renderer with no tab ends, after a short grace period if that makes
   going back quicker. The total is capped.
3. If a renderer dies, the window says so and offers to reload. A crash
   loop does not restart for ever.
4. A page that stops answering can be stopped. M3-45 owns the script
   time limit.

## Integration sketch

`RendererHost` tab and process records → shutdown or restart →
`spawn_confined` as today. A restarted renderer gets a new broker
connection and new grants, never the old ones.

## Reachability

`main.rs --window` (`ShellApp` → `host_worker` → `host_command_loop` → `RendererHost`) on every cross-site navigation, `leave_page`, `stop_loading` (Stop button / Escape), and 250 ms worker tick (`prune_dead_renderers` / `reap_idle_renderers`), as well as `AgentPageSession` (`mcp.rs` → `agent_worker_loop` → `RendererHost`).

## Result

Implemented renderer process lifetime management, crash recovery, crash-loop protection, and stop-loading across `RendererHost`, `window.rs`, and `mcp.rs`, and resolved all review findings on PR #174:

- **Idle grace period and process cap (`crates/spiral-browser/src/renderer_host.rs`):**
  - `RendererHandle` now tracks `idle_since: Option<Instant>`, set when the last tab leaves a site in `attach_tab` or `leave_page` and cleared on reuse.
  - Added `reap_idle_renderers()` (default grace period `DEFAULT_IDLE_GRACE_PERIOD = 5s`, configurable via `set_idle_grace_period`) and `enforce_renderer_cap()` (default `DEFAULT_MAX_RENDERERS = 4`, configurable via `set_max_renderers`), evicting the oldest idle renderer (or the tab's sole-owner previous site) before spawning a new one.
  - Added `SpawnCleanup` drop guard in `spawn_renderer` so cancelling a spawn future mid-`spawn_blocking` or mid-handshake kills and reaps the child, aborts the broker task, and removes runtime files without orphaning processes.
- **Crash detection, typed failure classification, reload recovery, and crash-loop guard (`crates/spiral-browser/src/renderer_host.rs`, `crates/spiral-browser/src/window.rs`):**
  - Added `prune_dead_renderers()`, `remove_dead_renderer()` (revoking detached tabs' grants and recording `recently_died`), and `take_dead_renderers()` so `host_command_loop` notifies `ShellApp` via `CRASH_GENERATION` regardless of which path detected the exit (`tick`, `Hover`, `Find`, `FindClear`, `Count`, `Field`).
  - Added `RendererFailureKind` (`ProcessStopped`, `CrashLoop`) and `take_last_failure_kind()` on `RendererHost` plus `CrashKind` in `window.rs`, replacing substring matching so non-crash host errors (such as process-cap refusals or refused spawns) surface their real error instead of "This page's process stopped".
  - Added `retry_failed_load` on `ShellApp` so reloading an already-presented page after a renderer crash, a stopped click, or a pre-navigation click failure preserves its history entry, forward history, and recorded initiator (withholding `SameSite=Strict` cookies on cross-site navigations); `retry_failed_load` is only set when a retry URL and initiator were recorded.
  - `FieldReply` now carries `crashed: Option<(CrashKind, McpSessionError)>` so a renderer dying during `FieldClick` / `FieldText` / `FieldKey` is reported immediately without falling through to `Click`, and `click_at` drains pending `CRASH_GENERATION` notices before dispatching.
  - `HostCommand::Navigate`, `Click`, `Scroll`, `Resize`, and `Field` now call `notify_if_presented_crashed` after sending an `Ok` frame so a renderer that dies while draining `NavigateComplete` is still reported.
- **Stopping and superseding in-flight pages (`crates/spiral-browser/src/window.rs`, `crates/spiral-browser/src/renderer_host.rs`):**
  - Added `RendererHost::stop_tab()` to detach a tab and shut down its renderer immediately without recording a crash.
  - `Interruptible::LeftPage` now calls `stop_tab` and clears `last_site`/`presented_url` so an interrupted exchange never leaves stale frames or a desynchronised IPC stream on a reused renderer.
  - `ShellApp::stop_loading()` now always presents the "Loading stopped" built-in page (including when stopping over an already-loaded remote page), keeping the shell interactive and the URL bar accurate.
  - Split `drive_field` into `exchange_field` and `drive_form_submit` so validated form submissions run asynchronously under `run_interruptible` and can be stopped via `stop_loading()` without blocking the event loop.
  - Cleared `navigation_in_flight` on trusted `about:`/`open_fixture` navigations and guarded `poll_frames` so stale superseded replies do not clear `navigation_in_flight` for a newer navigation, fixing the Windows `superseded_load_on_same_site_does_not_present_stale_frame` race.
  - Extracted `ShellApp::handle_escape_key` and checked `navigation_in_flight` before `field_focused` so Escape stops an in-flight form submission instead of blurring the field.
  - Dropped a site from `recently_died` when `spawn_renderer` succeeds so a same-tick crash notice cannot overwrite the newly spawned page, and drained `take_dead_renderers()` in `agent_worker_loop` after `reap_idle_renderers()`.
- **Integration tests (`crates/spiral-browser/tests/renderer_lifetime.rs`):**
  - 14 tests covering idle grace period + process cap, crash-loop limit, window crash detection + reload recovery, stopping an unresponsive page, cancelled-spawn OS process cleanup, superseded same-site load isolation, stop over an already-loaded page, crash reporting during hover, crash reload preserving history + cross-site initiator, typed failure classification, reload after stopping a click preserving history + initiator, crash reporting during click, stopping an unresponsive form submission, and Escape stopping an in-flight form submission while focused.

### Checks run

- `cargo test -p spiral-browser --test renderer_lifetime` — passed (14 passed, 0 failed).
- `just check` — passed (`cargo fmt --all -- --check`, `cargo clippy --locked --workspace --all-targets -- -D warnings`, `cargo test --locked --workspace`, `cargo build --locked --workspace`, `audit-orphan-exports.sh`, `audit-orphan-exports.sh --tool-coverage`, `audit-doc-drift.sh` all green).

### Leftovers

None.
