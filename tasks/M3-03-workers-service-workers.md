---
id: M3-03
title: Workers and service workers
status: done
branch: task/M3-03
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on:
  - M3-01
owns:
  - crates/spiral-vortex/
  - crates/spiral-browser/
  - crates/spiral-ipc/
  - docs/research/
  - docs/decisions/
accept:
  - "cargo test -p spiral-vortex -p spiral-browser"
  - "cargo deny check"
  - "just check"
---

# M3-03 — Workers and service workers

Dedicated workers first, then service-worker registration/lifecycle/interception sufficient for a named real-site corpus subset. Timers/event-loop primitives from the Vortex backlog (M3-09) are prerequisites where noted; sequence inside the task. Exit: corpus worker/SW features pass in the windowed shell.

## Result

Workers and service workers landed (ADR 0032):

- **Vortex timers/event-loop wiring** (named prerequisite):
  `setTimeout`/`setInterval`/`clearTimeout`/`clearInterval`
  installed in the interpreter; `pump_events` fires due
  timers with per-macrotask microtask drains, interval
  catch-up semantics, and a per-pump firing cap; `run()`
  pumps due timers after microtasks; `Vortex::pump` for
  hosts. The `event_loop` stub module is untouched (its
  queues remain unwired Phase-1 surface; the interpreter's
  own queues are the live ones — recorded in ADR 0032).
- **Dedicated workers** (`spiral-vortex::worker`): thread-
  per-worker hosting, own interpreter per thread, portable
  structured-clone messages across the boundary (functions/
  promises/proxies/symbols/bigints/cycles are errors —
  documented subset), `self`/`postMessage`/`onmessage`/
  `addEventListener`/`importScripts`/`close()`/`fetch()`
  globals, timers firing inside the worker.
- **Service workers** (`spiral-browser::service_worker`):
  browser-owned registry — confined script fetch, spawn,
  install→activate lifecycle run synchronously,
  scope-vs-script-directory validation, longest-scope
  fetch interception at the `PageSession::navigate` seam
  (respondWith replaces, no-claim passes through,
  claimed-but-failed surfaces as a network error).
  `navigator.serviceWorker.register` hook installed from
  the browser (`bind_service_worker_hook`); the installer
  also registers the M2-12 `navigator` global (previously
  pending `install_globals`).
- **Shell**: `ShellApp` holds the registry, attaches it to
  its session, and `--window --service-worker <url>`
  registers on open (confined client — a loopback SW URL
  is refused, verified live; hermetic tests inject a
  loopback factory and prove interception end-to-end:
  SW responds `from-sw` for `/svc/*`, network serves the
  rest).

Honest scope note: page `<script>` execution still does
not exist in the shell, so no page JS can call
`new Worker()` / `register()` yet — the hosts, registry,
hook, and interception seam are the shell surface page JS
binds to when script execution lands (recorded in
ADR 0032). `new Worker(...)` page binding is therefore
not claimed here.

Commands run (2026-12-21, task worktree):

- `cargo test -p spiral-vortex --lib` — 196 passed
  (timers/setTimeout/clear/interval/pump, portable
  round-trip + rejections, echo worker, worker timers +
  importScripts, close termination, SW fetch respond/
  passthrough, navigator hook resolve/reject).
- `cargo test -p spiral-browser --lib` — 78 passed
  (registry lifecycle, scope refusal, intercept replace/
  passthrough, no-registry network fallback, navigator
  hook end-to-end over loopback).
- `cargo deny check` — ok.
- `just check` — ALL GREEN. First run failed one clippy
  nit in the new test hook (`manual_inspect`); fixed.
- Manual: `--window --service-worker http://127.0.0.1:…/sw.js
  --url …/svc/page.html` — window alive in event loop;
  registration refused by confined egress (loopback class),
  navigation proceeded over the network, as designed.

Left open (recorded, ADR 0032 consequences): page
`new Worker()`/script-execution binding, Cache Storage,
non-blocking fetch dispatch, exact redirect hop counts in
SW-preserved navigations, `event_loop` stub retirement.

Review round 1 (DeepSeek via OpenRouter, REQUEST CHANGES on
2e82322) fixed, both reproduced by the reviewer first:

- **Lifecycle hang**: `dispatch_lifecycle` waited on all
  pending work (a repeating timer installed during
  `install` hung registration and the host Drop join
  forever). Now idle means "microtasks drained and no
  timer due", bounded thread-side by the dispatch timeout;
  `Drop` detaches instead of joining (explicit
  `shutdown()` still joins). Regression tests: interval
  install activates; dropping a host with a pending
  interval returns promptly.
- **Scope bypass**: script directory derivation by raw
  `rfind('/')` accepted cross-origin scopes for pathless
  script URLs. Scope validation now parses URLs with
  `spiral_core::Url`, requires same serialised origin, and
  requires the scope path under the script directory path.
  Regression tests cover pathless, wrong-port, and
  parent-scope refusals.
- Suggestions also taken: `FetchEvent` object type is now
  `fetch`; cancelled-timer bookkeeping prunes when no
  timers remain; the `navigate` doc comment moved back
  above `navigate` (it had drifted onto the setter).
