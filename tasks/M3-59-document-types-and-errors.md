---
id: M3-59
title: Respect content type and encoding, and show error pages
status: done
branch: task/M3-59
agent: claude/claude-opus-5-6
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
  # Added while working; reasons under Result, "Extra paths".
  - crates/spiral-browser/src/error_page.rs
  - crates/spiral-browser/src/lib.rs
  - crates/spiral-browser/tests/agent_session_isolation.rs
  - crates/spiral-browser/tests/agent_form_cookies.rs
  - crates/spiral-net/src/tls.rs
  - crates/spiral-fmt/src/
  - tasks/M3-41-remaining-default-styles.md
  - tasks/M3-56-browser-owned-cookies.md
  - tasks/M3-58-html-tree-construction.md
  - tasks/M3-63-background-downloads.md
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

**Done 2026-12-23.**

What a response is gets decided in `spiral_network::document_type`, from
the headers and the first 1,445 bytes, before any parsing.
`slice::read_document` applies it for the renderer, the in-process
session and the PNG slice.

1. **Types.** HTML types are parsed. Other text (`text/*`, JSON, XML,
   JavaScript) becomes a document of plain text nodes built one by one,
   so nothing in it can be markup or run. A missing or meaningless type
   is sniffed; with `nosniff` it is never HTML.
2. **Files.** The renderer stops reading and reports a file. The browser
   shows a page naming it, and saves it only on Cmd/Ctrl+D. It fetches
   the address the user went to, not one the renderer names.
   `downloads::safe_filename` reduces the server's name to one plain
   component: no separators, control or text-reordering characters,
   Windows device names or overlong names.
3. **Encoding.** Byte-order mark, then header, then `<meta>`, then
   UTF-8. `spiral-fmt` had `<meta>` ahead of the header, which is not
   the standard's order.
4. **Errors.** An error status with a body is shown as the page it is.
   Otherwise the network layer reports a typed reason
   (`spiral_core::LoadFailure`), and `error_page.rs` words it: what
   happened, what to do, and Cmd/Ctrl+R to retry. No certificate page
   offers a way past. The old page no longer stays up under the new
   address.
5. **Agents.** Same rules. `navigate` and form posts now succeed on an
   error page and say `(HTTP 404)`. A file is an error that says nothing
   was saved.

IPC protocol 7: `AgentErrorKind::Load` and `Download`, and
`AgentAction::PageStatus`. No `IPCMessage` variant changed: the window
asks the failed renderer why, as agent sessions already did.

### Found on the way

- Inside `<title>`, `<script>`, `<style>` and `<textarea>`, the
  tokeniser skipped one to three characters after every non-ASCII one.
  `café</title>` never closed. Goal 3 cannot hold with it, so it is
  fixed here with a test.

### Extra paths

- `error_page.rs`, `lib.rs`: the built-in pages, kept out of the
  already large `window.rs`.
- `spiral-net/src/tls.rs`: the only place that sees the rustls error,
  so the only place that can say why a certificate was refused without
  matching on message text.
- `spiral-fmt/src/`: the encoding order and the bug above.
- Two agent tests used a 500 page with a body as their failed
  navigation. That is now a page, so their 500 has an empty body.
- Four task files: they take the leftovers below.

### Decisions

- Offer, never auto-save: a page, or a compromised renderer, cannot put
  a file on disk without a key press.
- Unlabelled binary data under a bare `text/plain` is a file, as the
  standard says.

### Checks

- `cargo test -p spiral-browser --test document_types`: 7 passed.
- `cargo fmt --all -- --check`; `cargo clippy --locked --workspace
  --all-targets -- -D warnings`; `cargo build --locked --workspace`;
  `cargo test --locked --workspace` (1,614 passed, 2 ignored); both
  orphan-export audits; the doc-drift audit: all pass. These are the
  steps of `just check`, run separately.
- `tests/parser-wpt`: 693 of 1513, unchanged. `tests/real-site-corpus`:
  8 of 8.
- Expired, not-yet-valid, wrong-name and untrusted certificates are
  tested against a real handshake in `spiral-net`, and their wording in
  `error_page.rs`. Not tested end to end in the window: the renderer
  trusts only public roots, so a local expired certificate reads as
  untrusted there.

### Leftovers

- Runs of spaces inside a line of plain text collapse; indentation and
  blank lines are kept. `white-space` is M3-41.
- Downloads run in the browser without the page's cookies: M3-56.
- A download blocks the window until it ends: M3-63.
- A page with no declared encoding is read as UTF-8, where other
  browsers guess an older one: M3-58.
