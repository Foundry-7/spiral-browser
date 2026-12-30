---
id: M4-33
title: Resource hints and Speculation Rules
status: todo
branch:
agent:
depends_on:
  - M3-87
  - M4-07
owns:
  - crates/spiral-browser/
  - crates/spiral-browser/src/bin/spiral-renderer.rs
  - crates/spiral-network/
  - crates/spiral-core/src/lib.rs
  - crates/spiral-browser/tests/page_resource_hints.rs
  - docs/decisions/
  - tasks/M4-33-resource-hints-speculation-rules.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test page_resource_hints"
  - "just check"
---

# M4-33 — Resource hints and Speculation Rules

## Goal

1. Resource hints through the existing loader/broker policy: `<link rel=dns-prefetch|preconnect>` (bounded, no data leak beyond host resolution), `preload` for scripts/styles/fonts/images/media with `as`/`crossorigin`/`integrity`, `prefetch` with priority/low-priority cache and `fetchpriority` hints on elements.
2. Speculation Rules API subset for same-origin prefetch/prerender (`<script type="speculationrules">`): URL rule matching, `eagerness` (`immediate`/eager/moderate/conservative), anonymous-client-IP/privacy restrictions, no prefetch for credentialed/cross-site URLs, and browser-cancelled prerender on navigation elsewhere.
3. Hints never bypass CSP, cookies, egress policy or quota; prefetch/prerender memory is bounded and counted against the site; prerender activation reuses the already-fetched response safely with initiator/history rules.
4. Prove preload dedup with the actual resource fetch, prefetch cache separation and speculation-rule cancellation via `page_resource_hints.rs`; document intentionally unsupported hints.

## Integration sketch

Renderer parses hints/speculation rules and reports them to the browser; browser schedules network/loader work through the same policy and broker as normal navigations, reconciling with renderer fetches by cache key. Prerender uses a separate hidden tab/context only under same-origin rules; any IPC addition bumps `PROTOCOL_VERSION`.

## Reachability

`main.rs --window` → renderer hint/rules collection → browser loader/scheduler → network/cache → later resource or prerender activation. Prove with `page_resource_hints.rs` loopback request logging and memory checks.

## Result

_Not started._
