---
id: M3-95
title: Remaining WPT area harnesses
status: todo
branch:
agent:
depends_on:
  - M3-46
owns:
  - tests/
  - tasks/M3-95-remaining-wpt-harnesses.md
  - CHANGELOG.md
accept:
  - "cargo run --release --manifest-path tests/parser-wpt/Cargo.toml"
  - "just check"
---

# M3-95 — Remaining WPT area harnesses

Filed verbatim from `docs/research/2026-12-measurement-depth-2.md`.

Baseline-gated standalone harnesses like `parser-wpt` for
css-cascade/css-variables, `url/`, http-state/csp/
security-policy, and storage subsets; stage one harness
per branch (`task/M3-95-<slug>`), each ending in a
published baseline. No percentage quoted before its
harness runs. At claim time each branch names its own
harness command in `accept:` (the parser-wpt command
above is the exemplar pattern, not the deliverable).

## Reachability

Each staged harness run publishes its area baseline;
`gates/M3.md` records only measured rows.

## Result

_Not started._
