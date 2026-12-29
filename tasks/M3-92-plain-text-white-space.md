---
id: M3-92
title: Plain-text pages use white-space instead of padding for indentation
status: claimed
branch: task/M3-92
agent: opencode/openrouter/mistralai/mistral-5-flash
depends_on:
  - M3-41
owns:
  - crates/spiral-browser/src/slice.rs
  - crates/spiral-browser/tests/document_types.rs
  - tasks/M3-92-plain-text-white-space.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test document_types"
  - "just check"
---

# M3-92 — Plain-text pages use white-space instead of padding for indentation

M3-41 implemented `white-space` in Gyre (`pre` preserves
spaces, tabs and segment breaks), but `slice.rs` was
outside that task's `owns:`, so the migration here was
left over. `text_document` in
`crates/spiral-browser/src/slice.rs` still builds one
`div` per line and fakes indentation with a
`padding-left` computed from a fixed 8px character width,
because layout used to collapse every run of spaces;
runs of spaces inside a line of plain text still collapse
(the M3-59 leftover).

## Goal

1. `text_document` builds the plain text as preserved
   text (a single `pre`-styled block, or per-line blocks
   carrying `white-space: pre`), built node by node so
   nothing in it is ever read as markup, exactly as
   today.
2. Indentation and interior space runs survive layout at
   the shaped font advances (no fixed-pixel padding
   arithmetic), including tabs.
3. The `document_types` tests cover an indented,
   tabbed plain-text page end to end (indentation
   visible in the laid-out lines), and no other
   document-type behaviour changes.

## Reachability

`main.rs` (PNG slice and `--window`) → `slice::read_document`
→ `document_from_response` → `text_document`, for every
`text/*` response, then Gyre layout with the M3-41
`white-space` handling.

## Result

_Not started._
