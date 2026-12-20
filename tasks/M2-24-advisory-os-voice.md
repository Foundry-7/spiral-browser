---
id: M2-24
title: Advisory Tier 1 spike — Apple Foundation Models voice via Swift shim
status: claimed
branch: task/M2-24
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on:
  - M2-19
owns:
  - crates/spiral-agent/
  - crates/spiral-browser/
  - docs/research/
  - docs/decisions/
accept:
  - "cargo test -p spiral-agent -p spiral-browser"
  - "cargo deny check"
  - "just check"
---

# M2-24 — Advisory Tier 1 spike (ADR 0013, deferred from M2-19)

Follow-on spike ticketed 2026-12-19 after M2-19 Slice 1 landed
(PR #75; ADR 0016). Depends on the Tier 0 floor: facts,
classifier, claim verifier, corpus gates.

Scope (ADR 0013 Tier 1): Apple Foundation Models as the
macOS-first default voice — a Swift shim with guided
generation into the advisory schema, behind the M2-19
facts-only escalation contract:

- Swift shim + Rust FFI boundary, `#[cfg(target_os = "macos")]`
  with typed unavailable-errors elsewhere (never a silent
  fallback to another tier). Zero bundle weight: the OS
  provides the model.
- Guided generation constrained to the advisory claim schema;
  **every emitted claim verified against Tier 0 facts**
  (`verify_advisory`) before display — unverifiable claims are
  dropped or the whole voice output refused, recorded either
  way. The model carries no authority (ADR 0013): it cannot
  permit, block, or act.
- Measured on the M2-19 corpus (and M2-22 harness when it
  lands): detection vs the Tier 0 baseline by a recorded
  margin at the recorded false-positive ceiling, injection
  corpus must not flip verdicts, latency per page on the
  reference machine. Gate failure → Tier 0 templates only,
  recorded as an ADR 0013 amendment.

Windows AI APIs adapter only if the platform surface allows
(record the check; do not fake it). Provenance (ADR-0009):
every new `.rs` file carries the origin notice.
Sequencing note: claim serially vs M2-20..M2-23 (all own
`crates/spiral-agent/`).
