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

Implemented renderer process lifetime management, crash recovery, crash-loop protection, and stop-loading across `RendererHost`, `window.rs`, and `mcp.rs`:

- **Idle grace period and process cap (`crates/spiral-browser/src/renderer_host.rs`):**
  - `RendererHandle` now tracks `idle_since: Option<Instant>`, set when the last tab leaves a site in `attach_tab` or `leave_page` and cleared on reuse.
  - Added `reap_idle_renderers()` (default grace period `DEFAULT_IDLE_GRACE_PERIOD = 5s`, configurable via `set_idle_grace_period`) and `enforce_renderer_cap()` (default `DEFAULT_MAX_RENDERERS = 4`, configurable via `set_max_renderers`), evicting the oldest idle renderer (or the tab's sole-owner previous site) before spawning a new one.
- **Crash detection, reload recovery, and crash-loop guard (`crates/spiral-browser/src/renderer_host.rs`, `crates/spiral-browser/src/window.rs`):**
  - Added `prune_dead_renderers()` (polling `child.try_wait()`) and cleanup on IPC send/recv failure (`remove_dead_renderer`), recording unexpected exits per site in a sliding window (`CRASH_LOOP_LIMIT = 3` within `CRASH_LOOP_WINDOW = 30s`) and refusing restarts via `is_crash_looped()` once exceeded.
  - `host_command_loop` (`window.rs`) and `agent_worker_loop` (`mcp.rs`) now run a 250 ms `tokio::time::interval` tick to reap idle renderers and prune dead ones; when the presented site's renderer dies, `host_command_loop` notifies `ShellApp` via `CRASH_GENERATION` and `ShellApp::show_failure` renders a crash or crash-loop page offering reload.
- **Stopping unresponsive pages (`crates/spiral-browser/src/window.rs`, `crates/spiral-browser/src/renderer_host.rs`):**
  - Added `RendererHost::stop_tab()` to detach a tab and shut down its renderer immediately without recording a crash.
  - Switched `host_cmd` to `tokio::sync::mpsc::unbounded_channel` with `run_interruptible` (`tokio::select!`) in `host_command_loop` so `HostCommand::Stop` cancels an in-flight `Navigate` or `Click` immediately.
  - Added `ShellApp::stop_loading()`, Escape-to-stop while loading, and a Stop label/action in the status strip.
- **Integration tests (`crates/spiral-browser/tests/renderer_lifetime.rs`):**
  - Added 4 tests covering idle grace period + process cap, crash-loop limit, window crash detection + reload recovery, and stopping an unresponsive page.

### Checks run

- `cargo test -p spiral-browser --test renderer_lifetime` — passed (4 passed, 0 failed).
- `just check` — passed (`cargo fmt --all -- --check`, `cargo clippy --locked --workspace --all-targets -- -D warnings`, `cargo test --locked --workspace`, `cargo build --locked --workspace`, `audit-orphan-exports.sh`, `audit-orphan-exports.sh --tool-coverage`, `audit-doc-drift.sh` all green).

### Leftovers

None.
