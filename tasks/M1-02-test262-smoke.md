---
id: M1-02
title: Test262 smoke subset and Vortex baseline
status: done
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

## Result

Done. New dev-only runner crate `tests/test262-smoke/` (own
workspace, run via `--manifest-path`, mirroring M1-01) driving
`vortex_eval`, plus 326 vendored tc39/test262 fixtures
(stride-sampled per area from commit
`01b74227ad4a8b7d6c691b301eab3e575095c7b9`; provenance, quotas,
file list and the verbatim BSD licence are in
`fixtures/MANIFEST.txt`), an authored `assert`/`$DONE` harness stub
(`fixtures/harness/stub.js`, prepended to positive tests that use
the harness surface; negative tests always run bare), per-area
percentages, and a committed regression gate (`baseline.tsv`):
non-zero exit on a pass drop **or** a total-count change in either
direction. Cases run in supervised child processes (5s timeout):
the measured corpus had 0 timeouts and 0 crashes. Fail-closed
grading (async/module/raw/onlyStrict flags, unknown harness
includes, resolution-phase negatives, unsupported runtime error
types) is documented in the crate docs. First measured baseline:
38/326 = 11.7% overall.

| Area | Passed | % |
|---|---|---|
| built-ins/Array | 0/35 | 0.0 |
| built-ins/Boolean | 0/15 | 0.0 |
| built-ins/Error | 0/15 | 0.0 |
| built-ins/JSON | 0/10 | 0.0 |
| built-ins/Math | 0/25 | 0.0 |
| built-ins/Number | 0/25 | 0.0 |
| built-ins/Object | 0/25 | 0.0 |
| built-ins/String | 0/25 | 0.0 |
| language/expressions | 7/50 | 14.0 |
| language/global-code | 4/10 | 40.0 |
| language/identifiers | 5/10 | 50.0 |
| language/keywords | 10/10 | 100.0 |
| language/literals | 7/15 | 46.7 |
| language/source-text | 0/1 | 0.0 |
| language/statements | 5/35 | 14.3 |
| language/types | 0/20 | 0.0 |

Failure clusters (288 fails): 212 stub-prelude parse failures
(`ParseError: unexpected token ... Function` — the parser rejects
function declarations, so every `assert`-using positive fails at
the prelude today), 64 fail-closed unsupported (flags/includes/
phase/type), the rest genuine engine gaps (member access, calls,
`for` headers, ternary, class/arrow/destructuring). Keywords at
100% are genuine negative-parse passes. Engine-gap ordering for
M2 follows these clusters: function declarations/calls first.

Commands run (each as its own call):

- `bash scripts/doctor.sh` — healthy.
- Temporary probe integration test under
  `crates/spiral-vortex/tests/` (deleted before hand-in) via
  `cargo test -p spiral-vortex --test probe_tmp -- --nocapture` —
  recorded that only `console.log` calls work; functions, member
  access, `for`, ternary, `throw`/`try` all fail.
- Sparse clone of tc39/test262 into `.agent/test262-src` at
  `01b74227ad4a8b7d6c691b301eab3e575095c7b9`, then
  `node .agent/curate.mjs` — picked 326 fixtures and wrote
  `fixtures/MANIFEST.txt` (scratch clone and script deleted
  before hand-in).
- `cargo run --manifest-path tests/test262-smoke/Cargo.toml -- --write-baseline`
  — printed the table above (TOTAL 38/326, 11.7%) and wrote
  `baseline.tsv`.
- `cargo run --quiet --manifest-path tests/test262-smoke/Cargo.toml -- --verbose`
  — 288 FAIL lines: 212 `Function at`, 64 `unsupported`, 0 timeouts.
- `cargo clippy --manifest-path tests/test262-smoke/Cargo.toml --all-targets -- -D warnings`
  — clean after fixing 3 warnings in the new crate.
- `cargo fmt --manifest-path tests/test262-smoke/Cargo.toml` and
  `cargo fmt --manifest-path tests/test262-smoke/Cargo.toml -- --check`
  — clean.
- `cargo test --manifest-path tests/test262-smoke/Cargo.toml` —
  **pass** (10 unit + 3 integration tests). Accept command 1.
- `just check` — **ALL GREEN**. Accept command 2.

Left open: nothing in scope. Recording the baseline in `STATE.md`
is the orchestrator's post-merge wave update. No change under
`crates/spiral-vortex/tests/` was needed.
