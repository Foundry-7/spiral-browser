---
id: M2-04
title: DOM collections and attribute reflection IDL
status: done
branch: task/M2-04
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on:
  - M2-03
  - M1-01
  - M1-02
owns:
  - crates/spiral-dom/
  - crates/spiral-vortex/src/dom_bindings/
  - crates/spiral-vortex/src/builtins/
accept:
  - "cargo test -p spiral-dom -p spiral-vortex"
  - "just check"
---

# M2-04 — DOM collections and attribute reflection IDL

NodeList (live + static), HTMLCollection, DOMTokenList, Attr/NamedNodeMap, DocumentType surface, dataset camelCase mapping, and global attribute reflection (id/class/style/title/hidden/tabindex/contenteditable/inert/popover; lang/dir reflection lives in M2-12). JS bindings through dom_bindings with M1-01/M1-02 DOM subsets as the regression gate.

## Result

DOM collections and attribute reflection landed in `spiral-dom`
with JS-object builders in Vortex. The first dispatcher run
died on an OpenRouter credit limit after two edits; the
orchestrator completed the task in the same worktree.

What changed:

- `crates/spiral-dom/src/lib.rs`: attribute quartet
  (`get_attribute`/`has_attribute`/`remove_attribute`/
  `toggle_attribute`, with spec force semantics — force-true on
  a present attribute keeps its value) and `html_attribute_name`
  lower-casing for the IDL layer. `NodeList` (live children
  re-read per `resolve`, vs static query snapshots) and
  `HTMLCollection` (elements only, `named_item` by id), plus
  `child_node_list`/`static_node_list`/`element_children`/
  `static_html_collection`/`descendants_by_tag` constructors.
  `Attr`/`NamedNodeMap` snapshot surface with
  `get_named_item`/`set_named_item`/`remove_named_item`.
  `DomTokenList` view (`tokens` deduped first-wins, `add`/
  `remove`/`toggle`/`replace`/`set_tokens` with empty/whitespace
  token validation, `class_token_list` for `classList`).
  `dataset` conversions (`dataset_attribute_name` /
  `dataset_property_name`, rejecting `-`+lowercase property
  names) and Dom surface (`dataset_get/set/delete/names`).
  Global reflection: `id`, `className`, `title` (reflected
  strings), `hidden`, `inert` (booleans), `tabIndex` (parsed
  integer with focusability defaults: 0 for `button`/`input`/
  `select`/`textarea`/`a[href]`, else -1), `contentEditable`
  and `popover` (enumerated). Style reflection is layout-owned
  (M2-07/M2-08); lang/dir stay with M2-12 as planned.
  `document_type()` DOCTYPE surface accessor.
- `crates/spiral-vortex/src/builtins/dom.rs` (new): snapshot
  JS-object builders — `create_element_object` (tagName/
  localName, reflected globals, `classList`, `attributes`,
  `dataset`, `childNodes`, `children`), `create_node_list_object`,
  `create_html_collection_object`, `create_dom_token_list_object`,
  `create_named_node_map_object`, `create_attr_object`,
  `create_dataset_object`, `create_document_type_object`,
  `create_node_object`. The interpreter has no member/call
  dispatch yet (only `console.log`), so builders freeze the
  `spiral-dom` resolution at build time; liveness stays in
  `resolve()` and becomes visible to JS when M2-05 wires
  property access. Registered in `builtins/mod.rs`.
- `crates/spiral-vortex/src/dom_bindings/mod.rs`:
  `create_document_object` now resolves `doctype`,
  `documentElement`, and root `childNodes` from the Dom;
  `create_window_object` carries `length`. Both exercised by
  crate tests.
- `scripts/audit-orphan-exports.sh`: retired the
  `create_document_object`/`create_window_object` baseline
  entries (now referenced by crate tests; the audit flagged
  them stale and its self-test still passes). This is outside
  the task `owns:` list by necessity — the baseline is the
  mechanism that must track the wiring change.

Verification: `cargo test -p spiral-dom -p spiral-vortex`
(spiral-dom 28 lib tests, spiral-vortex 120 lib + 12 surface,
all passing, including 8 new spiral-dom tests and 6 new Vortex
builder/binding tests) and `just check` ALL GREEN (fmt, clippy
workspace -D warnings, workspace tests, build, orphan audit,
tool-coverage, doc-drift). No tracked baseline file changed:
the change is additive over the M2-03 arena (one fixed bug in
the newly-added `toggle_attribute`, caught by its own new test
before shipping).

Left open: live JS visibility of collections (M2-05 member
dispatch), style reflection (M2-07/M2-08), lang/dir reflection
(M2-12), `hidden=until-found` enumerated value (rendering
work).

Cross-vendor review round 1 (DeepSeek) requested changes on
five spec-correctness points; all verified against the living
standards and fixed before round 2: `DomTokenList::replace`
now follows Infra replace-within-set (earlier slot wins;
replace-with-self is a no-op, not a removal); `popover`
invalid-value default is Manual (empty value still Auto;
`hint` keyword included) and its setter stores the value
verbatim; `descendants_by_tag` excludes the start node;
`tabIndex` defaults cover the full spec element set (`a` any,
`area`, `frame`, `iframe`, `object`, `summary` in `details`)
with HTML integer parsing and `long` range; `contentEditable`
gains the `plaintext-only` state, writes `"true"` verbatim,
and rejects unrecognised values. The Vortex element builder
also reflects absent `popover` as `null`.
