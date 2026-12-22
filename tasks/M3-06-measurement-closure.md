---
id: M3-06
title: Measurement closure — Speedometer + WPT harnesses
status: claimed
branch: task/M3-06
agent: opencode/muse-ember-1.1
depends_on:
  - M3-01
owns:
  - tests/
  - crates/spiral-browser/
  - docs/research/
  - docs/decisions/
  - tasks/M3-06-measurement-closure.md
accept:
  - "cargo run --release --manifest-path tests/real-site-corpus/Cargo.toml"
  - "cargo run --release --manifest-path tests/layout-wpt/Cargo.toml"
  - "just check"
---

# M3-06 — Measurement closure — Speedometer + WPT harnesses

Close the M2 measurement debt: (1) Speedometer harness + recorded baseline on this machine (needs the M3-01 windowed shell; ADR 0011's NOT MEASURED becomes a number or an explicit permanent deferral with reason); (2) WPT harnesses that do not exist yet — layout reftests, css-cascade/css-variables, url/, http-state/csp/security-policy, storage subsets — each landing as baseline.tsv-gated standalone harnesses like parser-wpt; (3) Test262 expansion beyond the 326-case smoke subset, staged by failure cluster. No percentage is claimed for any area before its harness lands.

## Reachability

Harnesses drive the binary path (shell navigate → renderer after M3-19) wherever the measured feature lives there; a harness that calls a crate directly says so in its README. The real-site corpus harness is the M3 gate's "named corpus with a published pass rate" (gates/M3.md). Numbers go into gates/M3.md and STATE.md at the orchestrator's checkpoint.

## Result

_Not started._
