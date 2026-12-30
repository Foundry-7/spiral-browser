---
id: M4-17
title: Iframes and embedded documents
status: todo
branch:
agent:
depends_on:
  - M3-37
  - M3-58
owns:
  - crates/spiral-browser/
  - crates/spiral-core/src/lib.rs
  - crates/spiral-gyre/
  - crates/spiral-paint/
  - crates/spiral-vortex/
  - docs/decisions/
  - tasks/M4-17-iframes-embedded-documents.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test page_iframes"
  - "bash scripts/audit-doc-drift.sh"
  - "just check"
---

# M4-17 — Iframes and embedded documents

## Goal

1. ADR for embedded documents: `<iframe>`, `srcdoc`, `sandbox` token semantics, CSP `frame-src`/`frame-ancestors`, permissions policy and `postMessage` origin checks; cross-site frames get their own sandboxed renderer process (reusing M3-37's process/swap machinery) and never inherit the parent's privileges.
2. Implement same-origin iframe parsing/layout/render and the navigation/parent-child browsing-context model from the ADR, including frame scrolling, focus/hit-testing, history entries and removal; cross-site frames follow the ADR's process isolation path or are recorded as a named follow-up task.
3. `window.parent`/`top`/`frames`, `postMessage` with structured-clone/origin/source validation, and `iframe` load/error events respect the sandbox; scripts in a sandboxed frame cannot read parent DOM or bypass policies.
4. Iframe content is isolated from the parent renderer's DOM and budget; nested frame depth and count are bounded, and a hostile frame chain cannot exhaust the browser.

## Integration sketch

Parent renderer reports frame elements over IPC; the browser creates/attaches a child browsing context (same-site renderer reuse or a separate sandboxed `spiral-renderer` per M3-37), routes subresource/network via the broker under the child document's policy, and composites child frames in the parent's presented output without exposing raw sockets to either renderer. `postMessage` crosses via browser-mediated message ports with origin validation; any new `IPCMessage` bumps `PROTOCOL_VERSION`.

## Reachability

`main.rs --window` → renderer parses `<iframe>` → browser context/frame host → child document/renderer → composited Frame. Prove with `page_iframes.rs`: same-origin frame renders/interacts, sandbox blocks scripts/top-navigation, CSP blocks frame, and `postMessage` origin checks hold.

## Result

_Not started._
