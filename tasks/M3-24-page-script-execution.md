---
id: M3-24
title: Page script execution in the renderer
status: done
branch: task/M3-24
agent: opencode/muse-ember-1.1
depends_on:
  - M3-19
owns:
  - crates/spiral-vortex/
  - crates/spiral-dom/
  - crates/spiral-browser/src/bin/spiral-renderer.rs
  - crates/spiral-browser/tests/page_script.rs
  - crates/spiral-browser/Cargo.toml
  - Cargo.lock
  - tasks/M3-24-page-script-execution.md
  - docs/decisions/
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test page_script"
  - "just check"
---

# M3-24 — Page script execution in the renderer

Integration wave I-4 (ADR 0033; audit finding D9). The unmet M2
exit criterion "JS-driven pages render" (gates/M2.md). Vortex has a
tree-walker and bytecode VM, DOM collections and reflection, but
`spiral-browser` never invokes it; PR #110 (parked) built workers
and service workers on a seam no page script can reach.

## Goal

In the renderer (after M3-19), classic `<script>` elements (inline
and same-origin external, fetched through the renderer's client)
run in document order during parsing, with `document`/`window`
bindings over the renderer's DOM sufficient for: element lookup,
text and attribute mutation, element creation/insertion, `load`/
`DOMContentLoaded`, and timers (bring the timer work from PR #110
across rather than rewriting it). Mutations re-run style and layout
and the new frame goes back to the shell. CSP inline/eval checks
(deferred from M3-22) apply here.

Deviation (review round 3, recorded before coding):
`crates/spiral-network/src/lib.rs` (connector-purpose
derivation in `prepare`) and
`crates/spiral-network/tests/connector_client.rs` are
outside `owns:`. Cross-vendor review found script fetches
reached the broker as top-level navigations, skipping
Local Network Access; the fix belongs where the purpose
is derived — a renderer-side `set_top_level_site` would
still class same-origin script fetches as navigations
and miss DNS-rebinding to private addresses. Security
behaviour is not shipped as a workaround to stay in scope.

## Integration sketch

Shell navigate → renderer `Navigate` → fetch → parse (script
elements queued) → Vortex execution per script against DOM
bindings → layout → paint → IPC `Frame`. Boundary: page script is
untrusted input to the engine; it runs only inside the renderer.

## Reachability

As the integration sketch. `page_script.rs` loads a loopback page
whose inline script inserts a heading and whose timer changes its
text; the frame the shell receives shows the final text (pixel or
display-list assertion), and a CSP `script-src 'none'` page shows
the original.

## Result

Done 2026-12-22 (wave I-4; ADR 0041).

- **Timers (from PR #110, M3-03):** `setTimeout`/
  `setInterval`/`clearTimeout`/`clearInterval` in the
  Vortex interpreter (`ScheduledTimer`, `pump_events`,
  due-timer firing at the end of `run()`), with
  `Vortex::pump`/`next_timer_in` for hosts. The worker
  fields/globals from that branch stayed behind for
  M3-03. PR #110's runtime timer tests came across and
  pass.
- **CSP eval gate:** the `Function` constructor refuses
  when the realm verdict forbids it
  (`Vortex::set_eval_allowed`); tested both ways.
- **Live DOM bindings** (`dom_bindings`, over the shared
  `Rc<RefCell<Dom>>`): `getElementById`,
  `getElementsByTagName` (live items), `createElement`,
  `createTextNode`, `createDocumentFragment`,
  `appendChild`/`removeChild` (with detach/move and
  cycle check), attribute family, `textContent`
  getter/setter, reflected `id`/`className` accessors,
  `document.body`, `document.title` accessor,
  `addEventListener`/`removeEventListener` registry
  with host dispatch (`dispatch_page_event`). Unit
  tests prove arena mutation, tag queries, and
  DOMContentLoaded/load listener firing.
- **Renderer wiring:** after parse + document-context
  install, classic parser scripts run in document order
  (queued model, ADR 0041): inline needs the CSP inline
  verdict (nonce/hash honoured), external needs
  same-origin (this slice) plus the CSP fetch verdict
  and is fetched through the brokered client (10 MiB
  cap); `Function` needs `'unsafe-eval'` on every
  policy. Per-script failures log and skip. Then
  DOMContentLoaded (document, window), a bounded timer
  pump (1s shared deadline), load (window), pump again.
  Scriptless pages take the old path unchanged.
  Mutations flow into the existing layout/paint/title/
  find paths. `spiral-browser` depends on
  `spiral-vortex` now.
- **Evidence:** `page_script.rs` drives the real shell
  path against a loopback routing server — external
  script fetched by the renderer, inline insertion +
  mutation + DOMContentLoaded + 0ms timer all land in
  the presented frame (pixel-equal to the statically
  mutated page, pixel-different from the original), and
  `script-src 'none'` presents the original pixels
  (with a control render proving the script would have
  changed them).
- Commands (exact): `cargo test -p spiral-vortex --lib`
  — 195 passed, 2 ignored (191 before the review
  rounds). `cargo test -p spiral-browser --test
  page_script` — 5 passed (2 before the review rounds).
  `just check` — ALL
  GREEN on the formatted tree (fmt, clippy `-D
  warnings`, workspace tests + build, orphan-exports
  audit 0 orphans, doc-drift 0 findings; the first
  attempt failed clippy `redundant_closure` and fmt
  drift, both fixed and re-run). `bash scripts/doctor.sh`
  healthy at claim time.
- Review round 1 (cross-vendor REQUEST CHANGES; three
  blockers, all fixed and regression-tested): live-node
  building is now shallow + lazy + identity-cached (the
  recursive snapshot builder was exponential in nesting
  depth; deep/wide-tree test); timer pumping takes a
  host deadline checked between firings, including the
  pump inside `run()` (self-rescheduling-timer test);
  external-script same-origin is re-checked on the
  redirect-final URL (two-origin test). Suggestions
  also taken: throwing timer callbacks no longer fail
  the scheduling script, listener de-duplication,
  spec `removeEventListener` arity, `hidden`/`title`
  reflected accessors. Nonce-only policies fail closed
  on external scripts (recorded in M3-45).
- Review round 2 (cross-vendor REQUEST CHANGES; four
  blockers, all fixed or recorded): timer budgets are
  charged per execute/stage so fetch and script-body
  time cannot starve due timers (slow-external-script
  test); `appendChild(document)` is rejected at the
  arena (cyclic-tree test); the renderer pump logs a
  throwing callback and continues to later timers
  (staggered-throw test); `window` not being the global
  object is recorded in ADR 0041 and M3-45 (bare
  `addEventListener`/`self` globals added meanwhile).
  Suggestions taken: SRI `integrity` and JavaScript
  MIME refusal for external scripts, `window.onload`
  dispatch, empty-`src` skip, fresh
  `dataset`/`classList`/`attributes` views per read,
  first-frame pump returns early when the next timer
  falls past the budget. Recorded in M3-45: runaway
  script execution budget, deep-tree stack safety,
  `<body onload>` handler attributes.
- Review round 3 (cross-vendor REQUEST CHANGES; one
  security blocker): script fetches reached the broker
  as top-level navigations, skipping Local Network
  Access. Fixed at the seam in `spiral-network`
  `prepare` (deviation recorded under Goal): connector
  purpose is top-level only for real navigations,
  cookie semantics unchanged, with a recording-connector
  regression test covering the redirect hop
  (`connector_client.rs`). Per-hop same-origin redirect
  pinning for script fetches is recorded in M3-45
  under cross-origin scripts.
- Size: ~1.4k counted lines (tests/lockfile excluded) —
  over the 800 aim, under the 1,500 split line; timers,
  bindings and renderer wiring are one reachable path,
  and splitting would strand unreachable halves.
- Deviations: `tasks/M3-45-*.md` filed in this PR for
  the leftovers below (ADR 0033 leftover rule; outside
  this task's `owns:` by necessity). The round-3
  `spiral-network` deviation is recorded under Goal
  above. `spiral-fmt` untouched (queued post-parse model
  per the integration sketch); `spiral-dom` gained only
  the document-insertion guard (round 2).
- Left over → **M3-45**: module scripts; cross-origin
  external scripts CSP allows; `async`/`defer`,
  dynamically inserted scripts, parser-timed execution
  and `document.write`; a retained event loop across
  frames and input-event dispatch; `querySelector`,
  `innerHTML`, `insertBefore`/`replaceChild`/
  `cloneNode`, true internal node slots replacing
  `__spiralNodeId`; script-error reporting over IPC
  (renderer stderr today); `window` === global object
  identity; a runaway-script execution budget;
  deep-tree stack safety; `<body onload>` handler
  content attributes.
- Note for M3-03 (#110, parked): its rebase should drop
  the interpreter timer hunks — they land here.
