---
id: M2-03
title: Template content fragments and DOM node kinds
status: done
branch: task/M2-03
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on:
  - M0-03
  - M1-01
owns:
  - crates/spiral-dom/
  - crates/spiral-fmt/
accept:
  - "cargo test -p spiral-dom -p spiral-fmt"
  - "just check"
---

# M2-03 — Template content fragments and DOM node kinds

Template contents become a DocumentFragment contents owner (WHATWG 13.2.6.4.14 and 4.12.3) instead of element children; add DocumentFragment and DocumentType node kinds to spiral-dom and thread them through the tree builder and fragment algorithm. WPT template/tree-construction subsets (M1-01 harness) must not regress.

## Result

Template contents are now owned by a `DocumentFragment` and the
parser records a `DocumentType` node, with no change to the
committed WPT baseline (654/1513, 43.2% before and after).

What changed:

- `crates/spiral-dom/src/lib.rs`: new `DocumentFragment` and
  `DocumentType` node kinds as arena records sharing the one
  `NodeId` space, plus a `NodeKind` classifier
  (`node_kind`) covering all six kinds. Constructors
  `create_document_fragment`, `create_document_fragment_with_host`
  and `create_document_type`; accessors `get_document_fragment`,
  `get_document_type`, `template_content` (host link lookup) and
  `doctype_id`. `append_child`/`insert_child`/`remove_child`/
  `get_children`/`get_parent` handle fragments as parents,
  `appendChild` of a fragment moves its children (fragment itself
  never inserted), and appending a document type to the document
  sets the DOCTYPE link instead of entering `children`.
  Design note: the public `Node` enum is deliberately unchanged
  (element/text/comment/document payloads), so downstream
  exhaustive matches in layout/rendering stay exhaustive over
  renderable kinds and child walks never encounter template
  contents or a DOCTYPE. The fragment is linked from its host
  template element and the DOCTYPE from the `Document` node
  (`Document::doctype`); `get_node` returns `None` for
  fragment/document-type ids by contract, with
  `get_document_fragment`/`get_document_type`/`node_kind` as the
  typed routes to them. Recorded deviation from full DOM
  childNode semantics: `Document.children` therefore excludes
  the DOCTYPE node, and `descendants(template)` does not descend
  into contents (use `template_content` + traverse the fragment).
- `crates/spiral-fmt/src/html/tree.rs`: new `InTemplate`
  insertion mode. A `<template>` start tag in head, body,
  in-head-noscript, table, table-body, row, cell, select and
  nested-template contexts inserts the element, creates its
  contents fragment (`create_document_fragment_with_host`),
  pushes an active-formatting marker and switches to
  `InTemplate`; table-context tags inside template content
  switch to the matching table mode and are reprocessed, other
  tags reprocess in `InBody`. All insertion goes through an
  adjusted-parent helper, so content (elements, text, comments,
  foster-parented nodes, reconstructed formatting elements)
  lands in the fragment, never in the element. `</template>`
  is handled in every mode: pop to the innermost template,
  clear formatting elements to its marker, reset the insertion
  mode from the remaining stack. `flush_implicit` no longer
  auto-creates `<body>` while a template is open (found by the
  new tests: delegated `InBody` content created a body above
  the template and hijacked the parent). `handle_doctype` now
  receives the public/system identifiers and records a
  `DocumentType` node (first DOCTYPE in a valid position wins);
  quirks-mode behaviour is unchanged.
- `crates/spiral-fmt/src/html/fragment.rs`: a `template`
  context element now runs in `InTemplate` mode against a
  synthetic template whose contents fragment is the result
  owner, so fragment results are the fragment's children.
- Tests: 7 new colocated `spiral-dom` unit tests and a new
  integration suite `crates/spiral-fmt/tests/template.rs`
  (10 tests: contents ownership, nesting, text-first content,
  head/table contexts and mode restoration, formatting-scope
  clearing, lenient unclosed/stray templates, DOCTYPE fields,
  template-context fragments including table rows).

Commands run and outcomes (each as its own call):

- `bash scripts/doctor.sh` — healthy (all checks ok).
- `cargo test -p spiral-dom -p spiral-fmt` — PASS (accept):
  spiral-dom 20 unit + 3 iterator tests, spiral-fmt 97 lib +
  46 e2e + 3 error-surface + 12 fragment + 4 fuzz-smoke +
  7 noscript + 10 quirks + 10 template tests; 0 failed.
  (During development the template-first cases failed 5/10 on
  the implicit-body hijack described above; fixed, then green.)
- WPT harness (no-regression evidence): the in-tree
  `cargo run --locked --release --manifest-path tests/parser-wpt/Cargo.toml`
  refuses before running because that crate's lockfile predates
  the M2-02 workspace dependencies (pre-existing, outside this
  task's `owns:`; the tracked lockfile was not touched). Run
  instead from a scratch copy under `.agent/wpt-run` (deleted
  after): `cargo run --release --offline --manifest-path .agent/wpt-run/Cargo.toml`
  — PASS: `TOTAL 654/1513 43.2%`, every subset row identical
  to `tests/parser-wpt/baseline.tsv`, no `REGRESSION` lines.
  The two tokeniser panic lines printed are the harness's
  pre-existing caught-panic records (M1-01 documented).
- `cargo fmt --all` — applied (formatting of touched files only).
- `just check` — ALL GREEN: fmt, clippy `-D warnings`, full
  workspace tests, build, orphan-exports audit (spiral-dom
  13 symbols, all wired), tool-coverage, doc-drift 0 findings.

Left open:

- The html5lib dump renderer in `tests/parser-wpt` (outside
  `owns:`) does not render `DocumentType` or template
  `content` lines, so the one vendored template case
  (`tree-construction/tests18`, `<!doctype html><template>…`)
  still fails exactly as before (baseline unchanged). Rendering
  those lines is the follow-up for the task next owning the
  harness; counts above prove no regression, not an improvement.
- JS bindings (`template.content`, `document.doctype`) belong
  to M2-04's DOM IDL work; `InTemplate` delegation here is the
  spec-shaped subset (permanent mode switch on first start tag,
  mode recomputed by stack scan on `</template>`), not the full
  template insertion-mode stack.
- No paths outside this task's `owns:` were touched (changed:
  `crates/spiral-dom/`, `crates/spiral-fmt/`, this task file).
  Scratch files under `.agent/` were deleted before hand-in.
