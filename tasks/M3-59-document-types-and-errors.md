---
id: M3-59
title: Respect content type and encoding, and show error pages
status: todo
branch:
agent:
depends_on:
  - M3-22
  - M3-24
owns:
  - crates/spiral-browser/src/bin/spiral-renderer.rs
  - crates/spiral-browser/src/mcp.rs
  - crates/spiral-browser/src/slice.rs
  - crates/spiral-browser/src/window.rs
  - crates/spiral-browser/src/downloads.rs
  - crates/spiral-core/src/lib.rs
  - crates/spiral-network/
  - crates/spiral-browser/tests/document_types.rs
  - tasks/M3-59-document-types-and-errors.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test document_types"
  - "just check"
---

# M3-59 — Respect content type and encoding, and show error pages

Found in the 2026-12-23 plan check. The renderer parses every response
as HTML, whatever its `Content-Type`. **Reproduced:** with the
`page_script` test server sending `text/plain`, the page's scripts still
ran and all five tests passed. A site that lets people upload text files
relies on the browser not to run them.

By reading the same function (`navigate_inner`):

- Text is always decoded as UTF-8, though encoding detection exists
  (`parse_html_bytes`, M2-12).
- A 404 or 500 page is never shown. That, and any other failure, leaves
  the old page up, with only a log line.

## Goal

1. Only HTML types are parsed as HTML. `text/plain` shows as text and
   runs nothing. `nosniff` is honoured, and a missing type is sniffed as
   the MIME Sniffing standard says.
2. Types Spiral cannot show, and `Content-Disposition: attachment`, are
   offered as downloads through the M3-21 path, using the given file
   name safely.
3. The encoding comes from the header, byte-order mark or `<meta>`.
4. A server's error page is shown. A failed connection, name lookup or
   certificate shows a built-in page saying what went wrong in plain
   words (such as "this site's certificate expired yesterday"), what
   the user can do about it, and a way to retry. No way around a
   certificate error is offered.
5. Agent sessions follow the same rules, and the PNG slice
   (`slice.rs`) follows 1 and 3.

## Integration sketch

Response headers (renderer) → type decision before any parsing → HTML,
text, download request to the browser, or error report → browser draws
the built-in error page. Boundary: the browser, not the renderer,
decides to save a file and picks where.

## Reachability

`main.rs --window`, the agent session's `navigate` and the PNG slice
(`fetch_and_render`), on every load.

## Result

_Not started._
