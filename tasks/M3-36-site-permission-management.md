---
id: M3-36
title: View and change saved site permissions
status: done
branch: task/M3-36
agent: opencode/openrouter/mistralai/mistral-5-flash
depends_on:
  - M3-34
  - M3-51
owns:
  - crates/spiral-browser/src/local_network.rs
  - crates/spiral-browser/src/window.rs
  - crates/spiral-browser/src/main.rs
  - crates/spiral-browser/src/broker.rs
  - crates/spiral-network/src/lib.rs
  - tasks/M3-36-site-permission-management.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --lib local_network"
  - "just check"
---

# M3-36 — View and change saved site permissions

M3-34 saves Local Network Access answers in
`<profile>/local-network.txt`, but the only way to change one is to
edit or delete that file.

## Goal

1. The shell lists saved permissions and can reset or flip each one.
   A revoked permission applies to the next connect.
2. A fetch waiting on a permission prompt is not cut off by the
   client's 10 s request timeout: the time the user spends deciding
   does not count. WebSocket connects already wait.

## Integration sketch

Shell → `LocalNetworkAccess` (browser process, shared with every
renderer's broker) → saved file. Nothing here crosses to a renderer;
the file stays outside `<profile>/renderer/`.

## Reachability

`main.rs --window` → `run_window` → `ShellApp::on_key_press`
(Cmd/Ctrl+P) → `begin_permissions_view` →
`LocalNetworkAccess::saved_permissions` / `set_saved_permission`
(browser process, the same `LocalNetworkAccess` every renderer's
broker asks) → `<profile>/local-network.txt`, outside
`<profile>/renderer/`. Goal 2: renderer page `fetch()` or
subresource fetch → `spiral_network::Client::get_streaming` /
`request_with_headers` → `with_budget` (excludes recorded
`PermissionWait` time) → `BrokeredConnector` →
`BrokerClient::connect`, which holds a `PermissionWait` from the
first `PermissionPending` reply until the connect resolves. The
subresource loader's own 3 s budget still counts the wait —
M3-127.

## Result

Both goals implemented; all accept commands pass.

**Goal 1 — view, flip, reset.** `local_network.rs` gained
`SavedPermission`, `LocalNetworkAccess::saved_permissions()` (list,
ordered by origin then permission) and `set_saved_permission()`
(`Some(allowed)` saves and persists, `None` resets the pair to
unanswered and clears a this-run dismissal so the next connect asks
again; non-`https://` origins the file format could not hold are
refused). `window.rs` gained a modal permissions view on Cmd/Ctrl+P:
chrome-bitmap-font rendering straight to pixels (origins never go
through the page pipeline), arrows select, Space/Enter flips,
Backspace/Delete resets, Escape closes; it is drawn full-width over
the page after the prompts, owns the pointer while open, and
re-syncs from the shared state on every draw. Changes persist like
prompt answers and apply to the next connect.

**Goal 2 — the deciding time does not count.** `spiral-network`
`lib.rs` gained `PermissionWait` (a guard whose Drop records the
wait's full duration process-wide, plus an active-wait count) and
`with_budget`, which replaces the blunt `timeout(REQUEST_TIMEOUT, …)`
at all six request entry points (`request`, `request_with_headers`,
`post`, `post_chunks`, `get`, `get_streaming_timed`): recorded wait
time is subtracted from the elapsed count, and a request at its
boundary while a wait is active keeps waiting (polling every 50 ms)
instead of timing out. `broker.rs` `BrokerClient::connect` holds one
`PermissionWait` from the first `PermissionPending` reply until the
connect resolves, so fetches now wait like WebSocket connects
already did. Decision recorded in code: the record is process-wide
because the `Connector` trait carries no per-request state and the
renderer's client wiring lives in `bin/spiral-renderer.rs` (outside
`owns:`); overlapping waits each record their full duration, which
only ever extends a request's life, never shortens it.

**Commands run (all in this worktree):**

- `bash scripts/doctor.sh` — healthy.
- `cargo test -p spiral-browser --lib local_network` — **7 passed,
  0 failed** (accept command; includes the new
  `saved_permissions_list_flip_and_reset` and
  `reset_clears_a_this_run_dismissal`).
- `cargo test -p spiral-network --lib` — 158 passed, 0 failed
  (includes the three new `with_budget` tests).
- `cargo test -p spiral-browser --lib broker` — 11 passed, 0 failed
  (includes `a_permission_wait_is_recorded_for_the_request_timeout`,
  which drives a real brokered connect through a pending prompt and
  asserts the wait was recorded).
- `cargo test -p spiral-browser --lib` — 186 passed, 0 failed
  (includes the two new window tests). Note: run before
  `cargo build --locked --workspace`, the pre-existing
  `navigate_to_loopback_records_title_and_history` fails on renderer
  spawn in this environment; it fails identically on the clean tree
  (verified by stash) and passes once the workspace bins are built,
  as `just check` does.
- `cargo build --locked --workspace` — ok.
- `cargo test --locked --workspace` — 2082 passed, 0 failed.
- `just check` — **ALL GREEN** on the final tree: fmt, clippy
  `-D warnings`, workspace tests, build, orphan-exports (0 orphans;
  `PermissionWait`, `permission_wait_recorded`, `SavedPermission`,
  `saved_permissions`, `set_saved_permission` all consumed),
  tool-coverage, doc-drift (0 findings). Two fix rounds during the
  run: clippy `await_holding_lock` on the std test mutex → the three
  `with_budget` tests now serialise on a `LazyLock<tokio::sync::Mutex>`;
  doc-drift flagged `docs/product-feature-map.md:52` (M3-36 listed as
  open but done) → that audit-named line now reads
  `| Local Network Access permission | M3-34, M3-36 | M3-127 |`
  (the line edit is the one AGENTS.md §4.3 allows outside `owns:`).
- `cargo fmt --all` — applied before the final runs.

**Leftovers:**

- M3-127 (new task file, this PR): the subresource loader's per-page
  time budget (`subresource.rs`, outside this task's `owns:`) still
  counts permission-wait time, so a stylesheet/image fetch waiting
  on a prompt is refused at that budget; M3-127 also owns the
  optional per-request wait-accounting hardening.
- No `STATE.md` edit (orchestrator's, per AGENTS.md).
