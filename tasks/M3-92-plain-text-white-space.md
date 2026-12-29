---
id: M3-92
title: Plain-text pages use white-space instead of padding for indentation
status: done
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

`main.rs` headless → `fetch_render_and_write` → `fetch_and_render` →
`document_from_response` → `text_document` → `render_dom_core`.
`main.rs --window` → `run_window`/`RendererHost` → `spiral-renderer`
navigation → `slice::read_document` → `document_from_response` →
`text_document` → `render_dom_frame_view`. Both rendering paths call
Gyre `LayoutEngine` with the M3-41 `white-space` handling for every
`text/*` response.

## Result

Implemented per-line `white-space: pre` in `text_document`, removing
the fixed 8px indentation and tab padding while retaining node-by-node
text construction and the existing blank-line heights. Added a
`document_types` regression that drives a `text/plain` response through
document construction, Gyre layout, paint and rasterisation. It asserts
preserved leading and interior spaces, 8-column tab expansion, literal
markup text, zero left padding and common line origins.

Verification:

- `bash scripts/doctor.sh` — passed; `doctor: healthy`.
- `cargo fmt --all` — passed.
- `cargo test -p spiral-browser --test document_types` — passed;
  8 passed, 0 failed.
- `just check` — passed; `=== just check: ALL GREEN ===` (formatting,
  clippy, workspace tests and build, orphan-export and doc-drift audits).
- `git diff --check` — passed.

Leftovers: none.
