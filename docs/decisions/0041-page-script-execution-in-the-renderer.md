# ADR 0041 — Page script execution in the renderer

- **Date:** 2026-12-22
- **Status:** Accepted (implemented on branch `task/M3-24` for owner review; not yet merged)
- **Task:** M3-24
- **Builds on:** ADR 0008 (hybrid isolation), ADR 0033 (integration-first process; wave I-4), ADR 0037 (confined renderer spawn)
- **Supersedes:** nothing. The timer implementation it adopts
  was prototyped in PR #110 (M3-03, still parked).

## Context

Vortex could parse and run JavaScript, and `spiral-dom`
could model a document, but the two had never met in the
binary: the M2 exit criterion "JS-driven pages render" was
the one unmet row waived to this task (ADR 0033). The DOM
JS-object builders (M2-04) produced per-node snapshots with
no callable surface, and the interpreter had no timer
surface at all (`setTimeout` was absent; `event_loop` was
an unwired stub). PR #110 (M3-03 workers) prototyped
timers inside the interpreter on a seam no page script
could reach.

## Decision

1. **Page scripts run only in the renderer process.**
   `spiral-renderer`'s navigation path, after parsing and
   installing the document `SecurityContext` (M3-22),
   queues the parsed document's classic `<script>`
   elements in document order and executes them in Vortex
   against the renderer's arena DOM, before layout/paint.
   The browser process never executes page JS; the
   confined spawn (ADR 0037) is the boundary.
2. **Queued after parse, not interleaved with parsing.**
   `spiral-fmt` parses whole documents, so scripts run
   against the complete DOM (`document.write` and
   parser-inserted-script timing are out of subset; see
   M3-45). A throwing script is logged and skipped; later
   scripts still run.
3. **Live bindings over the shared arena.** The renderer
   owns `Rc<RefCell<Dom>>`; Vortex native methods
   (`getElementById`, `createElement`/`createTextNode`/
   `createDocumentFragment`, `appendChild`/`removeChild`,
   the attribute family, `textContent` and reflected
   `id`/`className` accessors, `document.title`) borrow it
   per call, so mutations are exactly what layout renders.
   Live node objects carry their arena id in a
   non-enumerable `__spiralNodeId` property. Lifecycle
   events are host-dispatched: `DOMContentLoaded` on
   document then window, `load` on window, with listener
   registration in a shared registry. `window` is a
   dedicated object carrying the timer/console globals
   and listener registration, not the global object
   itself: `window.x = 1` does not create a bare global
   binding (M3-45 owns the identity fix).
4. **Timers are interpreter state, brought across from
   PR #110.** `setTimeout`/`setInterval`/`clearTimeout`/
   `clearInterval` live in the interpreter; `run()` fires
   due timers after each script, and the renderer pumps
   with a 1-second wall-clock budget charged per script
   execute and per pump stage (fetch and script-body
   time excluded; a throwing callback is logged and
   pumping continues). Function callbacks only —
   string callbacks are a `TypeError`, never an eval.
5. **CSP decides before execution.** Inline scripts need
   the `script-src-elem` inline verdict (hash/nonce
   included) from the merged document policies; external
   scripts must be same-origin in this slice and pass the
   fetch verdict, fetched through the renderer's
   brokered, filtered, security-context client;
   `new Function` needs `'unsafe-eval'` on every policy
   (the interpreter carries the verdict as realm state).
   Cross-origin scripts allowed by CSP (e.g. CDNs) wait
   for M3-45.

## Consequences

- JS-driven pages now reach layout: mutations re-run
  style/layout/paint in the renderer and the frame the
  shell presents is the mutated page
  (`page_script.rs` proves it pixel-exactly, including the
  `script-src 'none'` refusal).
- The renderer gained a `spiral-vortex` dependency. The
  dependency direction stays down-only (browser → vortex →
  dom/core); page JS still has no path to browser-process
  capabilities beyond its own DOM and brokered fetches.
- M3-03's rebase (#110) should drop its interpreter timer
  hunks: the timers now land here under M3-24.
- Known subset limits are recorded in M3-45 (modules,
  cross-origin scripts, parser-timed execution, a retained
  event loop across frames, selector/`innerHTML` APIs,
  input-event dispatch).

## Alternatives rejected

- **Interleaved parse-time execution** (run each script as
  the parser reaches it): the HTML parser is whole-document
  and outside this task's ownership; the integration
  sketch already specified queued execution.
- **Snapshot objects with renderer-side sync-back**:
  repliable divergence between the JS view and the arena
  on every mutation, and getters would lie after external
  writes. Accessors over the shared arena avoid both.
- **String timer callbacks** (the historical `setTimeout`
  string form): an eval in disguise; CSP `'unsafe-eval'`
  must gate code generation, so they are a `TypeError`.
- **Executing in the browser process behind IPC DOM
  proxies**: puts untrusted code execution in the trusted
  process and reintroduces the M3-19 bypass class.
