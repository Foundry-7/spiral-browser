---
id: M3-43
title: Malformed HTML crashes the parser
status: todo
branch:
agent:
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

_Not started._
