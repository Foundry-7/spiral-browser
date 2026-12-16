---
id: M1-02
title: Test262 smoke subset and Vortex baseline
status: todo
branch:
agent:
depends_on:
  - M0-03
owns:
  - tests/test262-smoke/
  - crates/spiral-vortex/tests/
accept:
  - "Curated Test262 subset (a few hundred tests across language + builtins areas) runs through vortex_eval"
  - "Harness prints pass percentage by area and exits non-zero on regression vs the committed baseline"
  - "Baseline recorded in STATE.md by the orchestrator"
---

# M1-02 — Test262 smoke subset and baseline

Vortex today is a tree-walking interpreter with four small builtin
files (array, console, math, object). Nobody knows its Test262 score;
any number in older docs was invented. This task builds the measurement:
a curated subset runner (vendored test262 files, harness stubs for
`assert`/`$DONE`), per-area pass rates, and a committed baseline the
bytecode-VM work (M2) is gated against. V8 via the existing `v8` feature
remains the CI oracle for disputed outputs.
