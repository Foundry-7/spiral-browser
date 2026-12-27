---
id: M3-97
title: Scheduled wiring for corpus/layout/speedometer harnesses
status: todo
branch:
agent:
depends_on:
  - M3-46
owns:
  - .github/workflows/
  - tests/
  - tasks/M3-97-scheduled-measurement-wiring.md
  - CHANGELOG.md
accept:
  - "cargo run --release --manifest-path tests/real-site-corpus/Cargo.toml"
  - "cargo run --release --manifest-path tests/layout-wpt/Cargo.toml"
  - "cargo run --release --manifest-path tests/speedometer/Cargo.toml"
  - "just check"
---

# M3-97 — Scheduled wiring for corpus/layout/speedometer

Filed verbatim from `docs/research/2026-12-measurement-depth-2.md`.

Run `real-site-corpus`, `layout-wpt`, and `speedometer`
in `.github/workflows/scheduled.yml` (informational tier,
TOTAL lines to the summary) beside parser-wpt/Test262.
Outside M3-46's `owns:` by design, hence this ticket.

## Reachability

Weekly scheduled runs publish the TOTAL lines; a manual
`workflow_dispatch` proves the wiring before merge.

## Result

_Not started._
