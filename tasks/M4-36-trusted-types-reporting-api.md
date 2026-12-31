---
id: M4-36
title: Trusted Types and Reporting API
status: todo
branch:
agent:
depends_on:
  - M3-22
  - M3-45
owns:
  - crates/spiral-network/src/policy.rs
  - crates/spiral-network/src/lib.rs
  - crates/spiral-vortex/
  - crates/spiral-browser/
  - crates/spiral-browser/tests/trusted_types.rs
  - tasks/M4-36-trusted-types-reporting-api.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-network trusted_types"
  - "cargo test -p spiral-browser --test trusted_types"
  - "just check"
---

# M4-36 — Trusted Types and Reporting API

## Goal

1. Trusted Types (Baseline 2026): `TrustedTypePolicyFactory`/`TrustedTypePolicy` with `createHTML`/`createScript`/`createScriptURL` and default policies, DOM sink enforcement (`innerHTML`, `outerHTML`, script URLs, event handlers, `document.write`, eval-compatible hooks) under `require-trusted-types-for 'script'` CSP, `trusted-types` allowlist and `TrustedScript`/`TrustedHTML`/`TrustedScriptURL` plumbing.
2. Reporting API: `ReportingObserver`, report queuing/delivery, CSP violation reports (`CSPViolationReport`), `report-to`/`report-uri` endpoint handling and `NEL`-class basics where applicable; reports are bounded/batched and never leak more than the policy allows.
3. Reports and enforcement never bypass existing `SecurityContext`/CSP decisions; violation generation does not itself become an XSS/network-exfil path (endpoint policy/size/rate limits, no credentials unless policy allows).
4. Prove Trusted Types sink refusals/allowances and CSP report emission via `trusted_types` tests and a loopback reporting endpoint; unsupported reporting types are named gaps.

## Integration sketch

Renderer DOM sinks ask the Vortex Trusted Types policy checker before mutation; CSP policy evaluation produces violation reports that travel to the browser's Reporting API queue and are POSTed by the browser's network client under the document's reporting policy (bounded, brokered). Any new IPC message bumps `PROTOCOL_VERSION`.

## Reachability

Renderer page script/DOM sink → Vortex Trusted Types enforcement → CSP policy verdict → report queue → browser network POST; prove with loopback tests.

## Result

_Not started._
