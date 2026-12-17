---
id: M1-02
title: Test262 smoke subset and Vortex baseline
status: claimed
branch: task/M1-02
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on:
  - M0-03
owns:
  - tests/test262-smoke/
  - crates/spiral-vortex/tests/
accept:
  - "cargo test --manifest-path tests/test262-smoke/Cargo.toml"
  - "just check"
---

# M1-02 — Test262 smoke subset and baseline

Vortex today is a tree-walking interpreter with four small builtin
files (array, console, math, object). Nobody knows its Test262 score;
any number in older docs was invented. This task builds the measurement:
a curated subset runner (vendored test262 files, harness stubs for
`assert`/`$DONE`), per-area pass rates, and a committed baseline the
bytecode-VM work (M2) is gated against. V8 via the existing `v8` feature
remains the CI oracle for disputed outputs.

## Deliverable shape (binding)

- Dev-only runner crate under `tests/test262-smoke/` (own workspace,
  run via `--manifest-path`, like the M1-01 parser harness) driving
  `vortex_eval`. Vendored, curated subset of a few hundred Test262
  tests across the language and builtins areas, committed in-repo
  (never fetched at run time) with provenance documented in a
  manifest next to the fixtures (upstream repo + commit, subset
  rationale, licences). Any integration test under
  `crates/spiral-vortex/tests/` stays inside `owns:`.
- The harness prints a pass percentage per area and exits non-zero
  on regression against the committed baseline file — where
  "regression" covers both a pass-count drop and a total-count
  change in either direction (the M1-01 lesson: deleting failing
  cases must never pass silently).
- Fail-closed grading (M1-01 lesson): a test counts as passed only
  when its expected outcome genuinely occurs. Tests using features
  the interpreter does not have yet, harness/library features the
  stubs do not provide, or negative/async expectations the runner
  cannot honour count as failures with a recorded reason — never
  as passes, and never silently skipped. Document the grading
  limits in the crate docs.
- All scratch/clone space stays inside the worktree (`.agent/`);
  headless permissions auto-reject external directories such as
  /tmp. The deliverable is the measured baseline: fill in the
  Result section with per-area percentages. Recording the baseline
  in `STATE.md` is the orchestrator's post-merge wave update.
