---
id: M3-45
title: Page script execution depth (modules, cross-origin scripts, retained event loop)
status: done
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

`spiral-renderer` (`serve_navigation` -> `Session::navigate` ->
`run_page_scripts`) drives `Vortex`: cross-origin external
classic scripts and `type="module"` dependency graphs fetch
through `self.client` under the document `SecurityContext`;
immediate/`async` scripts run first (draining dynamically
inserted scripts), followed by `defer` classic and module
scripts, `DOMContentLoaded`, timers, `load`, `window.onload`,
and `<body onload>`. `page_script.rs` proves cross-origin
execution and `script-src 'self'` redirect blocking, module
import/export deferred execution, `defer` + dynamic `<script>` +
`querySelector`/`innerHTML` + `<body onload>`, and runaway
loop budget recovery. Retained post-first-paint timer frames
require `window.rs` worker polling (outside `owns:`).

## Result

Implemented the in-`owns:` page-script depth items across `spiral-dom`, `spiral-vortex`, `spiral-renderer.rs`, and `page_script.rs`:

- **Cross-origin external classic scripts** (`crates/spiral-browser/src/bin/spiral-renderer.rs`): lifted the M3-24 `same_origin` gate in `run_page_scripts` and `fetch_script_text`; cross-origin fetches and redirects ride the installed `SecurityContext` (`CspFetchKind::ScriptElem`, mixed content, egress policy). Note: `spiral-network`'s `csp_allows` takes no nonce parameter (outside `owns:`), so nonce-only policies continue to fail closed on external scripts.
- **ES modules (`type="module"`)** (`crates/spiral-vortex/src/parser/`, `vm/interpreter.rs`, `runtime/mod.rs`, `spiral-renderer.rs`): parsed `import`/`export` in module mode (`parse_module`), added isolated module-scope evaluation (`Vortex::parse_module_imports`, `Vortex::execute_module`) with default/named/namespace/`export * from` bindings, and wired post-order module graph fetching and deferred execution in `spiral-renderer.rs`.
- **`async`/`defer`, dynamic `<script>` insertion, and `<body onload>`** (`spiral-renderer.rs`): two-phase scheduling (immediate/`async` with dynamic `<script>` drain, then `defer` classic and non-`async` module scripts before `DOMContentLoaded`), plus `<body onload="...">` gated by `CspFetchKind::ScriptAttr`. `document.write` remains unsupported against `spiral-fmt`'s whole-document parser (outside `owns:`).
- **DOM API depth & stack safety** (`crates/spiral-dom/src/lib.rs`, `crates/spiral-vortex/src/value/object.rs`, `crates/spiral-vortex/src/dom_bindings/`): added `insert_before`, `replace_child`, `clone_node` (iterative), and `clear_children` on `Dom`; replaced observable `__spiralNodeId` with an internal `JsObject::node_id` slot; unified `window === globalThis`; added Proxy-backed live `NodeList`/`HTMLCollection`, `insertBefore`/`replaceChild`/`cloneNode`, CSS selector engine (`querySelector`/`querySelectorAll`), and iterative HTML fragment serialiser/parser (`innerHTML`); made `collect_text_into` and `find_element_by_id` iterative.
- **Runaway script budget** (`crates/spiral-vortex/src/vm/interpreter.rs`, `vm/stack_vm.rs`, `runtime/mod.rs`, `spiral-renderer.rs`): added `Vortex::set_execution_deadline` checked in both the interpreter and stack VM, returning non-catchable `VortexError::Internal` so tight loops (even inside `try/finally`) abort within `PAGE_EXEC_BUDGET` (2s).

### Verification
- `bash scripts/doctor.sh` — exit 0 (`doctor: healthy`).
- `just test-fast spiral-dom` — exit 0 (29 unit + 3 integration tests passed).
- `just test-fast spiral-vortex` — exit 0 (199 unit passed, 2 ignored, 38 surface tests passed).
- `cargo test -p spiral-browser --test page_script` — exit 0 (9 passed, 0 failed).
- `just check` — exit 0 (`cargo fmt --all -- --check`, `cargo clippy --locked --workspace --all-targets -- -D warnings`, `cargo test --locked --workspace`, `audit-orphan-exports.sh` 0 orphans across 23 crates, `audit-doc-drift.sh` 0 findings).

### Left open (outside `owns:`)
- Retained post-first-paint event loop across frames (requires `crates/spiral-browser/src/window.rs` worker loop to poll unsolicited `RendererToBrowser::Frame` messages; `M3-60` / follow-up).
- Script error reporting over IPC (requires `crates/spiral-core` `RendererToBrowser` contract update, ADR 0033).
- Broker-attested agent session origin and agent renderer profile persistence (requires `crates/spiral-browser/src/agent_renderer.rs`, M3-27 leftovers).
- Nonce-authorised external scripts (`crates/spiral-network/src/lib.rs` `csp_allows` nonce parameter).
- Deep-tree stack safety in layout (`crates/spiral-gyre/`).
