---
id: M3-84
title: DOM reflection depth — lang/dir methods, hidden=until-found, live reflection
status: todo
branch:
agent:
depends_on:
  - M3-09
owns:
  - crates/spiral-dom/
  - crates/spiral-vortex/
  - docs/research/
  - docs/decisions/
  - tasks/M3-84-dom-reflection-depth.md
accept:
  - "just test-fast spiral-dom reflected"
  - "just check"
---

# M3-84 — DOM reflection depth

Remainder of the M3-09 DOM items (the M3-09 Result records
the split; builder-level `lang`/`dir` snapshot reflection and
`install_globals` registration for the encoding/navigator
builders landed there):

- **`lang`/`dir` reflection methods in `spiral-dom`.** The
  DOM crate has `reflected_string`/`get_attribute` reads but
  no named `lang`/`dir` reflection accessors (the builder in
  `spiral-vortex` reads attributes directly). Add the methods
  (get/set with the enumerated `dir` value rules:
  `ltr`/`rtl`/`auto`, invalid-value default `ltr`,
  missing-value default) and move the builder onto them.
- **Enumerated `hidden=until-found`.** `hidden` reflection in
  `spiral-dom` is boolean presence today; the IDL attribute is
  enumerated (`hidden`, `until-found`, missing/invalid-value
  defaults) while the content-attribute helpers keep their
  toggle semantics. Add the enumerated accessor pair without
  breaking `toggle_attribute("hidden", …)` behaviour pinned by
  the existing tests.
- **Live reflection accessors.** Element builders snapshot
  attributes into JS data properties; writes from script do
  not write back to the DOM (and attribute changes do not
  show). Convert the reflected set (id/class/title/lang/dir/
  hidden/tabIndex/contentEditable/inert/popover and friends)
  to accessor properties over the live `NodeId`, in
  `dom_bindings` order so M3-45's page-script depth keeps
  working.

## Reachability

DOM reflection reaches pages through M3-24/M3-45 (renderer
page scripts, live `NodeId` wrappers). The `spiral-dom`
methods are exercised from the Vortex builders (their
consumer) and the crate's own tests.

## Result

_Not started._
