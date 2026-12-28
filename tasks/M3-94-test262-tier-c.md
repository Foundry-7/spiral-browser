---
id: M3-94
title: Test262 Tier C expansion
status: todo
branch:
agent:
depends_on:
  - M3-46
  - M3-81
  - M3-80
owns:
  - tests/test262-smoke/
  - tasks/M3-94-test262-tier-c.md
  - CHANGELOG.md
accept:
  - "cargo run --release --manifest-path tests/test262-smoke/Cargo.toml"
  - "just check"
---

# M3-94 — Test262 Tier C expansion

Filed verbatim from `docs/research/2026-12-measurement-depth-2.md`.

Feature-gated areas (generators/async, BigInt, modules,
Symbol-keyed depth) vendored after their engine
prerequisites land (M3-81 generators/private fields, M3-80
BigInt/strict mode); harness unsupported-flag failures
stay fail-closed and counted, never hidden.

## Reachability

`tests/test262-smoke` tier run publishes the expanded
score with the refreshed baseline in the same PR.

## Result

_Not started._
