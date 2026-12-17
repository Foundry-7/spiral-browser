---
id: M1-01
title: WPT parser harness and compliance baseline (spiral-fmt)
status: claimed
branch: task/M1-01
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on:
  - M0-03
owns:
  - tests/parser-wpt/
  - crates/spiral-fmt/tests/
  - crates/spiral-fmt/fuzz/
accept:
  - "cargo test --manifest-path tests/parser-wpt/Cargo.toml"
  - "cargo test -p spiral-fmt --test fuzz_smoke"
  - "just check"
---

# M1-01 — WPT parser harness and baseline

The June blueprint (`docs/architecture/wpt-integration.md`, archived)
described this harness but it was never built; `tests/` holds only a
`.gitkeep` today.
Build the smallest honest version: a dev-only runner crate under
`tests/parser-wpt/` consuming vendored html5lib-tests JSON fixtures
(tokenizer.dat / tree-construction `.dat` files), reporting per-subset
pass rates for `spiral-fmt`. html5ever may be used **dev-only** as an
oracle for fixture format questions; it does not enter shipped code.

Also add parser fuzz targets under `crates/spiral-fmt/fuzz/` (cargo-fuzz-compatible targets plus a `fuzz_smoke` integration test under `crates/spiral-fmt/tests/` that exercises the same entry points without cargo-fuzz — the accept command runs the smoke test) covering tokeniser/tree-builder entry points, run as part of the harness work.

The deliverable is the baseline number and the failure clusters it
reveals — M2 parser work is ordered by those clusters, not by intuition.
The harness prints pass percentages per subset and exits non-zero on
regression vs its committed baseline file. Recording the baseline
percentages in `STATE.md` is the orchestrator's post-merge wave-update
job, not part of this task's hand-in (task PRs never edit STATE.md).

Glue note (2026-12-17): the original prose accept items were replaced
with the executable commands above before dispatch, because the runner
re-runs every accept command at hand-in verification.
