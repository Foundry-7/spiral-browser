---
id: M3-19
title: Shell renders through per-site renderer processes
status: claimed
branch: task/M3-19-renderer-renders
agent: opencode/muse-ember-1.1
depends_on:
  - M3-01
  - M3-02
owns:
  - crates/spiral-browser/src/window.rs
  - crates/spiral-browser/src/renderer_host.rs
  - crates/spiral-browser/src/bin/spiral-renderer.rs
  - crates/spiral-browser/src/slice.rs
  - crates/spiral-browser/src/shell.rs
  - crates/spiral-browser/src/tab.rs
  - crates/spiral-browser/src/lib.rs
  - crates/spiral-browser/tests/shell_isolation.rs
  - crates/spiral-browser/tests/renderer_host_spawn.rs
  - crates/spiral-ipc/
  - crates/spiral-core/src/
  - Cargo.lock
  - tasks/M3-19-shell-through-renderer.md
  - docs/decisions/
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test shell_isolation"
  - "cargo test -p spiral-browser --test renderer_host_spawn"
  - "just check"
---

# M3-19 — Shell renders through per-site renderer processes

Integration wave I-2 (ADR 0033; audit finding D2). Today
`window.rs` builds a `Client` and calls `PageSession::navigate`
in the browser process, then parses, lays out and paints there.
`RendererHost` (M2-13) exists but the shell never uses it, and
`spiral-renderer` only answers protocol messages. ADR 0008 makes
isolation the default for untrusted content.

## Goal

Every navigation the shell classifies `PerSiteProcess`
(`classify_url`) is fetched, parsed, laid out and painted in that
site's renderer process; the browser process receives finished
tiles (or a display list) over IPC and presents them. Fixture
pages (`spiral-fixture://`) and `about:` stay `SharedTrusted`.

## Slices (one PR each, ≤ 800 counted lines; branches `task/M3-19-<slug>`)

1. **Renderer renders.** `spiral-renderer` gains the fetch → filter
   → parse → layout → paint pipeline (reusing `slice.rs`) and a
   `BrowserToRenderer::Navigate` → `RendererToBrowser::Frame`
   exchange carrying tiles. IPC types are versioned
   (`PROTOCOL_VERSION` bump) with size limits per message type well
   under `MAX_FRAME_LEN`.
2. **Shell routes navigation.** `ShellApp::navigate_to` goes through
   `RendererHost::ensure_renderer` + navigate for `PerSiteProcess`
   URLs and presents the returned frame. Fetches stop blocking the
   event loop: the shell polls the renderer and redraws on arrival.
3. **Remove the in-process path.** `window.rs` no longer holds a
   network `Client` or parses network bytes. Find-in-page and
   history read what the renderer reports (title, final URL, text
   matches over IPC).

## Integration sketch

`main.rs --window` → `run_window` → `ShellApp::navigate_to(url)` →
`classify_url` → (`PerSiteProcess`) `RendererHost::ensure_renderer`
→ IPC `Navigate` → `spiral-renderer` fetch/parse/layout/paint → IPC
`Frame` → `ShellApp::draw`. Boundary crossed: browser ↔ renderer
process. Policy: the renderer is untrusted; every message from it
is validated (tab id, sizes, protocol version) before use.
Sandboxing the spawned renderer is M3-08 (needs this task and
M3-25).

## Reachability

As the integration sketch. `shell_isolation.rs` proves it: a loopback
page opened through the shell's navigate path spawns exactly one
renderer for its site, the frame comes back over IPC, and the
browser-process `PageSession` never sees the page bytes (assert
through a counting test seam, not a code comment).

## Out of scope (owned elsewhere)

- Agent/MCP `PageSession`s, which also parse in the browser process: M3-27.
- `SecurityContext` on the renderer's fetch path: M3-22.
- OS sandbox on the spawn: M3-08 / M3-25.

## Result

In progress (wave I2, claimed 2026-12-21; owner decisions: RGBA pixel
frames, renderer fetches).

Deviation recorded per AGENTS §4 (outside `owns:`): slice 1 adds one
match arm to `crates/spiral-browser/src/event_loop.rs` — the new
`Frame` protocol variant breaks its exhaustive match, so the arm
(treat a frame like `DOMLoaded` for tab chrome state) is
compile-required wiring, behaviour-equivalent for existing paths.

- Slice 1 (`task/M3-19-renderer-renders`, PR #118): protocol v3
  `Frame` + caps/validation in `spiral-core`; `spiral-renderer`
  runs fetch/filter/parse/layout/paint and returns RGBA frames;
  `renderer_host_spawn` now drives real loopback fetches.
