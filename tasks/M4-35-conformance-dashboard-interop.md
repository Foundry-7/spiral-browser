---
id: M4-35
title: Web-platform conformance dashboard (WPT, Interop 2026, Test262)
status: todo
branch:
agent:
depends_on:
  - M3-95
  - M3-98
  - M3-100
  - M3-101
owns:
  - tests/
  - scripts/
  - .github/workflows/
  - docs/research/
  - tasks/M4-35-conformance-dashboard-interop.md
  - CHANGELOG.md
accept:
  - "cargo run --release --manifest-path tests/parser-wpt/Cargo.toml"
  - "cargo run --release --manifest-path tests/test262-smoke/Cargo.toml"
  - "just check"
---

# M4-35 — Web-platform conformance dashboard (WPT, Interop 2026, Test262)

## Goal

1. Publish and regression-gate a single conformance dashboard for the areas this repo can measure: parser WPT, CSS/HTML/DOM/accessibility WPT area harnesses from M3-95, layout reftests, Test262 smoke/tier baselines, real-site corpus and Speedometer workload, plus an Interop 2026 focus-area scoreboard where WPT tests are feasible.
2. Add scheduled/CI wiring so each harness records baseline deltas and fails on regression (reusing M3-97's scheduled wiring); document exact commands, pass denominators and machine/method per number in `docs/research/` — no percentage without a harness run.
3. Link the honest capability claims in README/STATE/architecture to harness evidence and add a "what we do not claim" section; never compare against Chrome/Firefox/Safari scores unless measured on the same tests/machine.
4. Prove the dashboard run via the harness accept commands and a CI job/self-test that catches a planted baseline regression.

## Integration sketch

Harness binaries under `tests/` run locally and in the scheduled/CI workflow on GitHub-hosted runners only: `permissions: contents: read`, no secrets, no self-hosted runner, and fork PR code never executes on owner hardware. The workflow consumes the checked-in baselines and public-download fixtures, writes only workflow artefacts/logs, and fails on regression; scheduled wiring reuses M3-97's pattern.

## Reachability

Developer/CI workflow: harness binaries under `tests/` produce baseline files; scheduled/CI workflow and dashboard docs consume them. No browser binary path; this is the measurement surface behind public claims.

## Result

_Not started._
