---
id: M3-75
title: Module semantics depth (hoisting, live bindings, re-exports, SRI) and document.write
status: todo
branch:
agent:
depends_on:
  - M3-45
owns:
  - crates/spiral-vortex/
  - crates/spiral-fmt/
  - crates/spiral-dom/
  - docs/decisions/
  - crates/spiral-browser/src/bin/spiral-renderer.rs
  - crates/spiral-browser/tests/page_script.rs
  - docs/product-feature-map.md
  - tasks/M3-75-module-semantics-depth.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test page_script"
  - "cargo test -p spiral-vortex"
  - "just check"
---

# M3-75 — Module semantics depth and document.write

M3-45's Result names its module subset gaps: imports are
bound in statement order rather than hoisted, imported
bindings are snapshots rather than live bindings,
`export {}` evaluates at statement position, named
re-exports (`export {x} from …`) are unsupported,
submodule SRI is not checked, and module dependency URLs
resolve against the pre-redirect URL. It also records
`document.write` as unsupported against `spiral-fmt`'s
whole-document parser.

## Goal

1. Imported bindings are live: mutating an export in the
   exporting module is visible to importers, and function
   declarations hoist across the module graph as ECMAScript
   requires.
2. Named re-exports (`export {x} from …`, `export * as ns
   from …`) resolve through the graph.
3. Submodule fetches are SRI-checked like the entry module
   (integrity verdicts per hop under the document policy),
   and dependency URLs resolve against each module's
   final (post-redirect) URL.
4. `document.write`: either a bounded subset that cannot
   resurrect parser-inserted scripts unsafely, or a
   recorded ADR decision to keep it unsupported with the
   named TypeError — decided by evidence in the Result,
   not left implicit.

## Reachability

`main.rs --window` → module graph with live bindings,
re-exports and SRI-checked submodules mutates the
presented frame. `page_script.rs` grows per item. This
task is engine-internal (no new IPC/browser path), so no
integration sketch is required; the SRI and resolution
items ride the M3-45 module fetch path in
`spiral-renderer.rs` under the existing `SecurityContext`.

## Result

_Not started._
