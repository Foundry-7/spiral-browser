---
id: M3-45
title: Page script execution depth (modules, cross-origin scripts, retained event loop)
status: claimed
branch: task/M3-45
agent: antigravity-cli/gemini-4-hydrogen-medium
depends_on:
  - M3-24
owns:
  - crates/spiral-vortex/
  - crates/spiral-dom/
  - crates/spiral-browser/src/bin/spiral-renderer.rs
  - crates/spiral-browser/tests/page_script.rs
  - crates/spiral-browser/Cargo.toml
  - Cargo.lock
  - tasks/M3-45-page-script-depth.md
  - docs/decisions/
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test page_script"
  - "just check"
---

# M3-45 — Page script execution depth

Follow-up to M3-24 (ADR 0041), which landed the first
reachable slice: classic parser scripts queued after
parse, same-origin external scripts, live DOM bindings, a
bounded per-navigation timer pump, and CSP
inline/fetch/eval verdicts. This task owns the recorded
subset limits, in roughly this order:

- **Cross-origin external classic scripts** allowed by
  the document CSP (the M3-24 same-origin gate lifts;
  mixed-content/CORS verdicts ride the installed document
  `SecurityContext`; nonce-authorised external scripts
  included — URL verdicts take no nonce input today, so
  a nonce-only policy fails closed on external scripts).
- **Module scripts** (`type="module"`): same-origin module
  graph fetch through the renderer client, deferred
  execution order, `import`/`export` surface as far as
  Vortex supports it (named gaps, never silent mis-runs).
- **`async`/`defer` and dynamically inserted scripts**
  (no longer all document-order), and a decision on
  parser-timed execution/`document.write` against the
  whole-document parser.
- **A retained event loop across frames**: timers and
  registered listeners firing after the first paint
  produce new frames over IPC (today the per-navigation
  runtime is discarded after a 1s timer budget).
  Input-event dispatch to page listeners lands here;
  M3-54 delivers the clicks and M3-55 the typing. Element listeners registered today
  (`node:<id>` targets) are stored but never dispatched.
- **DOM API depth**: `querySelector(All)` over a real
  selector engine, `innerHTML`, `insertBefore`/
  `replaceChild`/`cloneNode`, live `NodeList` objects in
  JS (today's collections freeze item identity at build
  time), and replacing the observable `__spiralNodeId`
  property with a real internal slot.
- **Script error reporting**: failures are renderer
  stderr only today; surface them over IPC.
- **Broker-attested agent session origin** (M3-27
  leftover, ADR 0042): trust classification consumes the
  renderer-reported final URL; attest it from the
  browser-side broker's observed dials instead.
- **Agent renderer profile persistence** (M3-27
  leftover): agent renderers keep HSTS in memory unless
  an embedder passes the shell profile directory through
  `AgentRendererConfig`.
- **`window` identity**: `window` is a dedicated object,
  not the global object (`window.x = 1` creates no bare
  global; `var` declarations do not land on `window`).
- **Runaway script budget**: no execution deadline/fuel
  bounds a tight script loop; the shell times out the
  navigation but the renderer process keeps the core.
  Needs an interpreter budget and a renderer
  termination policy.
- **Deep-tree stack safety**: script-built deep chains
  reach recursive walkers (`textContent`, id/tag lookup,
  layout) that can overflow the stack.
- **Event-handler content attributes**: `<body onload>`
  and friends do not run (`window.onload` property and
  `addEventListener` do).

## Integration sketch

Shell navigate → renderer `Navigate` → fetch → parse →
queued script execution (M3-24) → lifecycle/timer pump →
layout/paint → IPC `Frame`; cross-origin and module
fetches ride the same brokered, filtered client under
the document `SecurityContext` (boundary: network;
policy: M2-11 suite). A retained loop adds
renderer→shell `Frame` messages after `NavigateComplete`
— that wire change needs its own design note here before
dispatch (ADR 0033 serialised-contract rule).

## Reachability

`page_script.rs` grows per item: a CSP-allowed
cross-origin script (second loopback origin) mutates the
presented frame; a module script's deferred mutation
lands; a timer past the first paint presents an updated
frame without a new navigation.

## Result

_Not started._
