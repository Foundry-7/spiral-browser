---
id: M3-01
title: Windowed shell slice (winit, macOS first)
status: done
branch: task/M3-01
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on:
  - M2-14
owns:
  - crates/spiral-browser/
  - crates/spiral-ui/
  - crates/spiral-theme/
  - docs/research/
  - docs/decisions/
accept:
  - "cargo test -p spiral-browser"
  - "cargo deny check"
  - "just check"
---

# M3-01 — Windowed shell slice (winit, macOS first)

First windowed browser (PLAN M3): winit shell on macOS with a screenshot gate on the GitHub-hosted macOS runner, rendering through the existing retained display list / tile seam. Includes the recorded live-wiring leftovers from M2-18..M2-31: current-origin supply into `AuthorizeCall` at the navigate seam, redirect-final URL supply (ADR 0017/0018 seams), signals extractor from the live pipeline into `PageSignals`, ask-budget default pricing as the shell decision (ADR 0018), and the agent settings surface (provider picker consumption of models.dev `CatalogueSource`/`refresh_error`, Bonsai component install UX). Exit: window opens, named fixture corpus renders, screenshot gate green in CI.

## Result

Windowed shell slice landed (ADR 0030):

- **Window**: new `crates/spiral-browser/src/window.rs` — winit
  0.30 event loop (macOS first) presenting the software
  framebuffer via softbuffer 0.4, through the same
  parse→layout→paint→tile pipeline as the PNG slice
  (`render_html_frame` split from `render_html` over one
  shared core in `slice.rs`). CLI `--window [--fixture alpha|beta]`;
  Esc/close exits. Verified live on the task host: process
  stayed in the event loop and logged the fixture open.
- **Screenshot gate**: `screenshot_png` + byte gate test
  against committed `alpha-slice.png`/`beta-slice.png`.
  The committed PNGs were M1-03-era bytes (5662/6416 B)
  already recorded stale by M2-14; regenerated from current
  output via the slice binary (alpha 5509 B, beta 6092 B —
  exactly M2-14's recorded current sizes) and pinned.
- **`spiral-ui` unfrozen** (ADR 0010's consumer condition):
  `BrowserUi`/`Tab` are `pub` and driven by the window
  module; unused `log`/`thiserror` deps dropped.
- **Navigate-seam live wiring** (ADR 0018 open items):
  `PageSession::navigate` is streaming and stores the
  resolved final URL; the MCP bridge supplies it as
  `AuthorizeCall::redirect_final_url` (buffered POST path
  supplies its target as-is, documented — that client
  reports no final URL). `PageSession::page_signals()`
  extracts structural `PageSignals` (origin, form shapes;
  no values) with honest gaps documented in code + ADR
  (certificate = TLS-fetch outcome, redirect len is a
  lower bound, prompts/dark patterns unobserved).
- **Ask budget**: `DEFAULT_ASK_BUDGET = None` shell decision
  (ADR 0030 §4) + `AgentRuntime::open_with_ask_budget`.
- **Settings surface data** (`settings.rs`): models.dev
  provider picker preserving `source`/`refresh_error`;
  Bonsai component presence status. CLI `--agent-settings`
  prints the bundled-corpus picker (57 rows verified).

Deviation from `owns:` (recorded per AGENTS §4.3): `Cargo.lock`
changed for the new `winit`/`softbuffer` dependencies (their
versions are declared in `crates/spiral-browser/Cargo.toml`,
inside `owns:`; the lockfile update is unavoidable and
reviewable as its own diff hunk). No other out-of-owns paths.

Left open (recorded, owned elsewhere): live fetch-on-navigate
and interactive URL bar (M3-02), GPU presentation behind the
tile seam (M3-12), exact redirect hop counts and certificate
chain inspection in the signals extractor, settings *widgets*
over the settings data (shell chrome work).

Commands run (2026-12-21, task worktree):

- `cargo test -p spiral-browser -p spiral-ui` — pass
  (54 lib tests in spiral-browser incl. screenshot gate,
  signals extractor, settings; integration suites green).
- `cargo test -p spiral-browser` — pass (all suites).
- `cargo deny check` — advisories/bans/licenses/sources ok.
- `just check` — ALL GREEN (fmt, clippy `-D warnings`, full
  workspace tests, build, orphan audit 0, doc-drift 0).
  First run failed one clippy nit (single-pattern match in
  the new draw path); fixed, re-ran green.
- Manual: `--window --fixture alpha` opened on this Mac and
  stayed in the event loop (log: "windowed shell opened
  fixture alpha"); `--agent-settings` printed 57 picker
  rows; unknown fixture name errors listing the corpus.
