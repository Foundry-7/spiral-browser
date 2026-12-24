---
id: M3-72
title: Page script error reporting over IPC
status: todo
branch:
agent:
depends_on:
  - M3-45
owns:
  - crates/spiral-core/src/lib.rs
  - crates/spiral-browser/src/bin/spiral-renderer.rs
  - crates/spiral-browser/src/window.rs
  - crates/spiral-browser/src/event_loop.rs
  - crates/spiral-browser/src/error_page.rs
  - crates/spiral-browser/tests/script_error_reporting.rs
  - docs/product-feature-map.md
  - docs/decisions/
  - tasks/M3-72-script-error-reporting.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test script_error_reporting"
  - "just check"
---

# M3-72 — Page script error reporting over IPC

M3-45's Result records this leftover: uncaught page script
errors die inside the renderer. The window cannot show
that a page's script failed, and a runaway-budget abort is
indistinguishable from a quiet page. Reporting crosses the
renderer → browser IPC trust boundary, so the contract
change needs an ADR (ADR 0033 rule for IPC changes).

## Goal

1. The renderer reports uncaught script errors — thrown
   values, load failures of page scripts, and budget
   aborts — to the browser over a new `RendererToBrowser`
   variant, with source URL/line when the Vortex carries
   them.
2. Reports are bounded and untrusted: message text is
   length-capped in the renderer before sending, and the
   browser treats it as plain text (never markup) when
   surfacing it.
3. The window surfaces the failure (status strip and/or
   error page detail per the existing trusted-surface
   rules) without letting page content restyle or spoof
   browser chrome.

## Integration sketch

`spiral-renderer.rs` error paths (script run, timer pump,
module fetch) → capped `RendererToBrowser::ScriptError`
(via `crates/spiral-core`, protocol bump + ADR in this
PR's `docs/decisions/`) → `window.rs` host loop records
per presented page → trusted surface renders it as text.
Boundary crossed: renderer → browser IPC. The browser
must not trust the report's structure beyond the capped
fields: unknown/oversized reports are dropped, and a
report never changes which document is presented.

## Reachability

`main.rs --window` → page throws → renderer reports →
status strip shows a script-error indication for the
presented page. `script_error_reporting.rs` covers: a
thrown error is reported and shown as text, a budget abort
is reported as such, an oversized message arrives capped,
and markup in a message renders inertly.

## Result

_Not started._
