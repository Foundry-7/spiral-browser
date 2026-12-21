# ADR 0032 — Workers and service workers: thread-per-worker hosting, registry interception

- **Date:** 2026-12-21
- **Status:** Accepted (implemented by M3-03)
- **Task:** M3-03

## Context

M3-03 brings dedicated workers and service workers. The
constraints found in the tree: Vortex values are
`Rc`-shared and thread-local (nothing crosses threads);
the `event_loop` module was a Phase-1 stub whose timers
never fired and which no code called; `setTimeout` family
did not exist at all; `queueMicrotask` and promise jobs did
exist and drain after each script. Page `<script>`
execution does not exist in the shell yet (Vortex is not
invoked by the binary to run page scripts), so the
worker's "main thread" counterpart is the browser-process
session/host surface, not page JS — this slice lands the
hosting and interception seams page JS will bind to, and
says so plainly rather than implying pages already run.

## Decision

1. **Timers wired into the interpreter** (prerequisite the
   task names). `setTimeout`/`setInterval`/`clearTimeout`/
   `clearInterval` register natively; `pump_events` fires
   due timers with a microtask drain after each macrotask
   and a per-pump firing cap; intervals advance from their
   fired deadline (catch-up for elapsed periods, bounded).
   `Vortex::run` drains microtasks then pumps due timers;
   `Vortex::pump` drives hosts incrementally. Subset:
   function callbacks only (string timers are a TypeError),
   numeric ids, intervals clamped to >= 1ms.
2. **Thread-per-worker hosting in Vortex**
   (`spiral-vortex::worker`). Each worker is a thread
   owning its interpreter; the host drives it over channels
   (post message, lifecycle dispatch, fetch dispatch,
   shutdown). Values cross as `PortableValue` — the
   structured-clone plain-data subset: functions, promises,
   proxies, symbols, bigints and *cycles* are errors across
   the boundary (in-realm `structuredClone` still preserves
   cycles; the portable tree cannot). Worker globals:
   `self`, `postMessage`, `addEventListener`/`onmessage`,
   `importScripts`, `close()`, timers, `fetch()`. Script
   text comes from a caller-supplied resolver — the engine
   never touches the network.
3. **Service workers: browser-owned registry**
   (`spiral-browser::service_worker`). Registration
   fetches the script through the confined client factory,
   spawns the worker, and runs install → activate to
   completion before reporting `Activated`. Scope defaults
   to the script directory; wider scopes are refused.
   Interception sits at the `PageSession::navigate` seam:
   longest-scope activated match gets the fetch event;
   `respondWith` (Promise or direct Response) replaces the
   response, no claim passes through to network, a claimed
   but failed/timed-out handler surfaces as a network
   error for that navigation rather than falling through
   silently. `Response`/`skipWaiting`/`clients.claim` are
   the supported SW-scope surface subset.
4. **Known limitations, recorded:** fetch dispatch is
   synchronous and blocks the navigating task (bounded by
   the dispatch timeout); `register_script` is a sync API
   that builds short-lived runtimes per fetch and must not
   be called from inside a tokio runtime; worker `fetch()`
   resolves through the resolver (status carried, but no
   request body/headers, no streaming); no Cache Storage,
   no `clients.matchAll`, no update lifecycle beyond
   re-register returning the existing activation. Installing
   `navigator.serviceWorker` also registers the M2-12
   `navigator` global for the first time (its
   `install_globals` registration was pending);
   `register()` without a browser hook rejects TypeError.

## Consequences

- `spiral-browser` now depends on `spiral-vortex`
  (down-only: shell over engines, no new upward edge).
- Vortex gains a real event-loop pump; M3-09's JS depth
  work (timers were its backlog item) starts from wired
  primitives instead of stubs.
- When page `<script>` execution lands, `Worker` and
  `navigator.serviceWorker` page bindings attach to these
  hosts without redesign; SW fetch interception then moves
  from the `PageSession` seam to the navigation pipeline
  proper (M3-09/M3-10 territory), with `respondWith`
  semantics unchanged.
