---
id: M3-51
title: Load external stylesheets
status: claimed
branch: task/M3-51
agent: opencode/muse-ember-1.1
depends_on:
  - M3-34
  - M3-50
owns:
  - crates/spiral-browser/src/bin/spiral-renderer.rs
  - crates/spiral-browser/src/subresource.rs
  - crates/spiral-browser/src/lib.rs
  - crates/spiral-browser/src/slice.rs
  - crates/spiral-browser/src/broker.rs
  - crates/spiral-network/
  - docs/decisions/
  - crates/spiral-browser/tests/page_subresources.rs
  - tasks/M3-51-subresource-loader.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test page_subresources"
  - "just check"
---

# M3-51 — Load external stylesheets

Nothing fetches a file a page refers to, except same-origin scripts
(M3-24). `README.md` lists this as missing, but no task owned it until
the 2026-12-23 plan check. This task adds the shared loader and its
first user, `<link rel="stylesheet">`. Images follow in M3-52.

## Goal

1. External stylesheets load and apply in document order with the
   `<style>` blocks. `@import` works to a stated depth.
2. One loader, with limits per page on count, bytes and time. A slow or
   missing file delays the first paint only up to a stated limit.
3. Every fetch is judged by the document's policies: CSP, mixed
   content, SRI, `nosniff` and stylesheet content type, referrer,
   cookies, filter rules.
4. Fetches use the broker's `Subresource` purpose, so Local Network
   Access applies.

## Integration sketch

Renderer finds the reference → `spiral_network::Client` under the
document `SecurityContext` → broker connect with
`purpose: Subresource` (M3-34, ADR 0039) → bytes back to the renderer.
Boundary: renderer → network. The page chooses the URL, so the broker's
egress and Local Network Access checks decide, not the renderer.

## Reachability

`main.rs --window` → `ShellApp::navigate_to` → renderer → loader.
`page_subresources.rs` covers a stylesheet that applies, and ones
refused by CSP, mixed content, SRI and content type.

## Result

_Not started._
