---
id: M3-100
title: Test262 Tier B expansion
status: todo
branch:
agent:
depends_on:
  - M3-46
owns:
  - tests/test262-smoke/
  - tasks/M3-100-test262-tier-b.md
  - CHANGELOG.md
accept:
  - "cargo run --release --manifest-path tests/test262-smoke/Cargo.toml"
  - "just check"
---

# M3-100 — Test262 Tier B expansion

Filed verbatim from `docs/research/2026-12-measurement-depth-2.md`.

Stride-sampled additions for Math, Number, String, Object,
Array (target +15…25 per area) at the pinned Test262
commit, MANIFEST addendum + refreshed baseline in the same
change, per the M3-06 closure doc staging. Tier A landed
in M3-46 (180/376 on the expanded subset).

## Reachability

`tests/test262-smoke` harness run publishes the tier
score; baseline.tsv refreshed in the same PR gates it.

## Result

_Not started._
