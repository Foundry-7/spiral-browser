---
id: M3-91
title: Element-target listener dispatch on the retained loop
status: done
branch: task/M3-91
agent: opencode/openrouter/~deepseek/deepseek-flash-latest
depends_on:
  - M3-71
owns:
  - crates/spiral-vortex/src/dom_bindings/mod.rs
  - crates/spiral-vortex/src/runtime/mod.rs
  - crates/spiral-browser/src/bin/spiral-renderer.rs
  - crates/spiral-browser/tests/retained_event_loop.rs
  - tasks/M3-91-retained-loop-element-dispatch.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test retained_event_loop"
  - "cargo test -p spiral-vortex"
  - "just check"
---

# M3-91 — Element-target listener dispatch on the retained loop

Leftover from M3-71. The retained loop dispatches window
clicks to `document`/`window` listeners and bubbles the
ancestor chain, but element-target (`node:<id>`) listeners
never run: the identity-cached live-node builder
(`live_node_value` and its `PageNodeCache`) is crate-private
to Vortex, so the renderer cannot build the hit node's live
wrapper to dispatch against. `RetainedRuntime::live_node`
in `spiral-renderer.rs` returns `None` until then.

## Goal

1. Vortex exposes a host-callable live-node lookup (the
   existing identity-cached builder, behind `pub`) so the
   renderer can resolve the hit node and its ancestors to
   their live wrappers.
2. Click dispatch in the renderer then runs target-phase
   and bubble listeners on elements with the hit node (or
   the current bubble target) as `event.target` /
   `currentTarget`, under the same per-callback deadline.
3. Clicks that land on form controls (the `FieldClick`
   path) dispatch click listeners too, before activation.

## Reachability

`main.rs --window` → `ShellApp::click_at` → renderer
`dispatch_click_listeners` → element listeners run with
the hit node as `event.target`. Clicks that land on an
enabled form control go `ShellApp::click_at` →
`BrowserToRenderer::FieldClick` → renderer
`dispatch_click_listeners` → `field_click` activation.
`retained_event_loop.rs` covers both an element listener on
the clicked band itself (mutating by id via `event.target`)
and a control click listener before activation.

## Result

Done.

What changed:

- `spiral-vortex`: `install_page_dom` returns its
  identity cache, `Vortex` retains the attached page's DOM,
  listener registry and cache, and `Vortex::live_node(id)` is
  the public host lookup over the existing
  `live_node_value` builder. `dispatch_page_event` now
  delegates to the new public
  `dispatch_page_event_with_current_target`, which takes
  separate `event.target` and `event.currentTarget` values
  (with `this` bound to the current target, and `bubbles`
  true for document and element targets).
- `spiral-renderer`: `RetainedRuntime::live_node` uses
  `Vortex::live_node`. `dispatch_click_listeners` resolves
  the hit node's wrapper once as the event target and each
  chain ancestor as the current target during the target and
  bubble walk, keeping the per-callback `PAGE_EXEC_BUDGET`
  deadline. `field_click`'s target walk is factored into
  `form_control_hit`; the `FieldClick` handler dispatches
  click listeners on enabled form controls before
  `field_click` focuses or activates them. Links and
  unhandled clicks still dispatch once on the `Click` path;
  disabled controls do not dispatch click listeners.
- Tests: colocated Vortex tests cover `live_node` identity
  caching / root / unknown-id / unattached cases and separate
  target vs current-target dispatch; `retained_event_loop.rs`
  adds an element-listener case (identity with
  `document.getElementById`, mutation of `#app` through
  `event.target.id`, presented-frame pixels) and a control
  click listener case on a checkbox through `FieldClick`.
- `CHANGELOG.md` records the user-visible change.

Commands run in this worktree (each as its own call):

- `bash scripts/doctor.sh` — healthy.
- `cargo fmt --all` — clean.
- `cargo test -p spiral-vortex live_node_lookup_is_identity_cached_and_rootless` — 1 passed.
- `cargo test -p spiral-vortex dispatch_page_event_with_current_target_distinguishes_target_and_bubble` — 1 passed.
- `cargo test -p spiral-browser --test retained_event_loop` — 8 passed, 0 failed.
- `cargo test -p spiral-vortex` — 241 unit passed (2 ignored) + 38 surface passed, 0 failed.
- `just check` — first run passed fmt, clippy, full
  workspace tests, build, orphan-exports and tool-coverage;
  the docs audit flagged `docs/product-feature-map.md:59`
  still listing M3-91 as open, which was updated in this PR.
  Final run after that fix: **ALL GREEN** (fmt, clippy
  `-D warnings`, full workspace tests, build, orphan-exports,
  tool-coverage, doc-drift 0 findings).

Leftovers: none. Element listeners remain click-only on
this loop; the broader event/observer surface stays in
M4-21.
