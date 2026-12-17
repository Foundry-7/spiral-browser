---
id: M1-01
title: WPT parser harness and compliance baseline (spiral-fmt)
status: done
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

## Result (2026-12-17, fix round for PR #16)

Delivered, all inside `owns:` (`tests/parser-wpt/`,
`crates/spiral-fmt/tests/`, `crates/spiral-fmt/fuzz/`):

- `tests/parser-wpt/` — dev-only standalone harness crate (own
  `[workspace]`, run via `--manifest-path`, like a tool). Library +
  `parser-wpt` binary + integration tests. Vendored fixtures under
  `tests/parser-wpt/fixtures/` (manifest in `MANIFEST.txt`):
  html5lib-tests tokenizer JSON (`tokenizer/{test1,test2,test4,
  entities,numericEntities,contentModelFlags}.test` from
  html5lib/html5lib-tests @ `c5495c5`) and html5lib tree-construction
  `.dat` files (`tests1`–`tests22` subset, from
  w3c/web-platform-tests `html/syntax/parsing/resources/` @
  `01803d4` — the standalone html5lib-tests repo no longer carries
  `.dat` files at HEAD; `git ls-tree -r HEAD` confirms; the task
  text's `tokenizer.dat`/`tree-construction/*.dat` paths do not
  exist upstream, so the real layout was used). Total 1,523 cases.
- Tokenizer subset drives the public tree-builder entry point
  (`spiral_fmt::parse_html`) since the tokeniser type is
  `pub(crate)`; checks expected start tags as an ordered subsequence,
  expected text runs verbatim, comments, and attributes. Honest
  limits are documented in the crate docs: non-Data initial states
  (RCDATA/RAWTEXT/script-data/content-model flags) cannot pass
  through that entry point — `contentModelFlags` measures 0/24.
- Tree subset renders the DOM in canonical html5lib `.dat` dump
  format (`| <tag>`, `"text"`, `<!-- -->`) and compares exactly;
  fragment cases run through `parse_html_fragment` with a synthetic
  context element.
- Baseline: `tests/parser-wpt/baseline.tsv`, regenerated with
  `parser-wpt --write-baseline`; the binary exits non-zero on any
  subset regression; `tests/harness.rs` asserts the same via
  `regressions()`.
- `crates/spiral-fmt/fuzz/` — cargo-fuzz targets `parse_html`,
  `parse_fragment`, `parse_css` (standalone workspace package,
  excluded from `just check`); `crates/spiral-fmt/tests/fuzz_smoke.rs`
  drives the same entry points without cargo-fuzz.

Measured baseline (2026-12-17, this parser): **693/1523 = 45.5%**
overall. Tokenizer: numericEntities 324/336 (96.4%), entities
67/80 (83.8%, named table largely absent by design), test2 37/46,
test4 63/85, test1 41/69, contentModelFlags 0/24. Tree-construction:
tests4 6/9 (66.7%), tests5 8/17, tests22 2/5, tests1 41/112 (36.6%),
tests16 66/197 (33.5%), tests6 17/52, tests2 14/63; zero on the
foreign-content-heavy files (tests10/11/12/17/18/19/21, SVG/MathML
unsupported) and tests7/tests9. Failure clusters for M2 ordering:
(1) attribute-name `=` handling, (2) nested-table foster parenting,
(3) foreign content, (4) named character references,
(5) content-model initial states.

Substrate defects found by the harness (outside `owns:`, not fixed
here): (a) tokeniser panic on `<z =>` family
(`pending_attributes.len() - 1` underflow,
`crates/spiral-fmt/src/html/tokeniser.rs:444`), recorded in
`fuzz_smoke::known_tokeniser_panic_is_recorded`; (b) tree-builder
stack-overflow abort (SIGABRT) inside `parse_html` itself on three
inputs — tests1 `<table><tr><tr><td><td><span><th><span>X</table>`,
the matching tests7 nested-table case, and the tests19
`<!doctype html><table><td><table><i>a<div>b<b>c</i>d...` case.
Tree cases run in supervised child processes of the harness binary
(START/RESULT protocol; parent records the signal and respawns), so
aborts become recorded failures instead of crashing the run. Both
defects are M2 parser work, ordered by the clusters above.

Exact commands run and outcomes:

- `bash scripts/doctor.sh` — healthy (all checks ok).
- `git clone --depth 1 --filter=blob:none --sparse
  https://github.com/html5lib/html5lib-tests.git
  .agent/wpt-upstream` (+ `git sparse-checkout set tokenizer
  encoding serializer`), `git ls-tree -r HEAD --name-only`,
  `git clone ... https://github.com/w3c/web-platform-tests.git
  .agent/wpt-upstream-wpt` (+ sparse `html/syntax/parsing`);
  fixtures copied into `tests/parser-wpt/fixtures/`, both clones
  deleted afterwards (`.agent/` is gitignored).
- `cargo test --manifest-path tests/parser-wpt/Cargo.toml` — pass
  (4 unit + 3 integration tests + doc-tests; accept command 1).
- `cargo test -p spiral-fmt --test fuzz_smoke` — pass, 4/4
  (accept command 2).
- `just check` — ALL GREEN (fmt, clippy `-D warnings`, workspace
  tests, build, both audits; accept command 3). One `cargo fmt
  --all` applied mid-run for the new test file's line wrapping.
- Harness binary `parser-wpt --write-baseline` — exit 0, wrote
  `baseline.tsv` with the rates above; a plain
  `parser-wpt` run exits 0 at baseline.

Leftovers: STATE.md baseline recording is the orchestrator's
post-merge wave update (per task text). The two substrate defects
above await M2. No html5ever oracle dependency was added — the
harness compares against the vendored expected outputs directly.
