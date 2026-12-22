---
id: M3-43
title: Malformed HTML crashes the parser
status: done
branch: task/M3-43
agent: claude/opus-5.6
depends_on:
  - M3-19
owns:
  - crates/spiral-fmt/
  - tests/parser-wpt/
  - tasks/M3-43-malformed-attribute-crash.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-fmt --test malformed_attributes"
  - "just check"
---

# M3-43 — Malformed HTML crashes the parser

`<p =x>` and `<p/=x>` panic the tokeniser, in release builds too
(measured 2026-12-22 on f269aff). `state_attribute_name` in
`crates/spiral-fmt/src/html/tokeniser.rs` takes
`pending_attributes.len() - 1` with no attribute pending; the index
wraps, then indexing panics at lines 480 and 659. Any page can end its
renderer process this way. The browser process is not affected, but
the page never loads.

M1-01 recorded this, and a second defect with no owner: three WPT
inputs with nested tables overflow the stack inside `parse_html` and
abort the process (`tests1`, `tests7`, `tests19`; see that Result).
Nesting is not needed: `<table><td><td>` is enough.

## Goal

- `=` before an attribute name starts an attribute whose name begins
  with `=` (WHATWG HTML 13.2.5.32, before attribute name state), from
  every state that reaches it.
- The three nested-table inputs parse without aborting.
- `fuzz_smoke::known_tokeniser_panic_is_recorded` becomes a test that
  the input parses.

## Reachability

Shell navigate → `spiral-renderer` → `spiral_fmt::parse_html`; the
command-line slice calls the same function. `malformed_attributes.rs`
parses the inputs above and checks the resulting attributes.

## Result

Done 2026-12-22 (claude/opus-5.6). Three crashes fixed, all in
`crates/spiral-fmt/src/html/`:

- **`=` before an attribute name** (`tokeniser.rs`). It now starts an
  attribute named `=...`. `<p/=x>` and `<p a="1"=x>` go through the
  same state, as the standard says; the second used to add to `a`.
- **Table stack overflow** (`tree.rs`). A cell, row or table start tag
  inside an open one was retried in the same mode for ever. The table
  modes now follow WHATWG HTML 13.2.6.4.9 to 13.2.6.4.15, with caption
  and column group modes added. Each `close_*` helper reports whether it
  closed anything, and the token is dropped if not, so every retry makes
  progress. Cell content now stays in its cell; it used to be moved in
  front of the table.
- **Stray end tags** (`tree.rs`), found by fuzzing. `</title>` with no
  open title emptied the stack of open elements, and a later `</a>`
  could then panic. An end tag with nothing to close is now ignored.

Evidence:

- `cargo test -p spiral-fmt --test malformed_attributes`: 6 passed. On
  the old parser all 6 fail (panic, stack overflow or wrong tree).
- WPT parser, release: 654/1513 to **693/1513 (45.8%)**. No subset fell,
  and no input aborts the harness. `baseline.tsv` is regenerated.
- Random table and formatting markup, as documents and as fragments in
  13 contexts: 3.7 million inputs, no panic. The fuzzer was a scratch
  program; `every_short_table_sequence_ends` keeps the exhaustive short
  cases.

`fragment.rs` expected a `<tbody>` inside a `<tbody>` context; it now
expects the `<tr>` directly, per the standard.

The score in `gates/M3.md`, and the documents checked against it, change
at the next wave checkpoint.
