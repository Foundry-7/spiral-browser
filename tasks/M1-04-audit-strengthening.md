---
id: M1-04
title: Strengthen the orphan-exports audit (scope and self-test)
status: done
branch: task/M1-04
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on:
  - M0-03
owns:
  - scripts/audit-orphan-exports.sh
  - AGENTS.md
  - docs/architecture.md
accept:
  - "bash scripts/audit-orphan-exports.sh --self-test"
  - "bash scripts/audit-orphan-exports.sh"
  - "just check"
---

# M1-04 — Strengthen the orphan-exports audit

Known weaknesses (cross-vendor review, PR #7 round 1): the audit only
scans `lib.rs` for capitalised `pub` items, so lowercase `pub fn`s are
never checked; a crate's own `tests/` count as consumers, so a symbol
named only by a surface test reads as "wired" (the AGENTS.md definition
requires a consumer outside the home crate — surface tests only count
until this task lands an exclusion or a stricter mode); and the header
comment's consumer definition disagrees with the implementation's
`src/` exclusion.

Fix: scan module files (not just `lib.rs`) for all `pub` items, add a
`--self-test` mode that builds a temp fixture workspace with a known
orphan (lowercase `pub fn`, unconsumed) and a known wired symbol and
asserts the audit flags exactly the orphan, and align the header
comment with the real consumer definition. Keep the default-mode exit
contract (0 clean / 1 orphans / 2 usage) so `just check` and CI are
unaffected.

## Result

What changed (only the three `owns:` paths, plus this task file):

- `scripts/audit-orphan-exports.sh` rewritten as a two-gate audit.
  Candidates are now every top-level `pub` item in every
  `crates/<crate>/src/**/*.rs` module file (any letter case, so
  lowercase `pub fn`s are checked), plus `pub use` re-export names
  including multi-line `pub use foo::{...}` blocks and `as` aliases.
  Documented exclusions: `pub mod` names, `pub(crate)`-style
  restricted visibility, and indented items (impl/trait methods and
  struct fields, reached through their type).
- Default gate: fails when a candidate is referenced nowhere
  outside its own declaration/re-export lines anywhere in the
  workspace `.rs` corpus (`crates/**` plus `tests/**` harness
  crates) — i.e. dead `pub` surface. A four-entry explicit baseline
  names the known dead items (`spiral-fmt:MAX_NESTING_DEPTH`,
  `spiral-vortex:Completion`, `spiral-vortex:create_document_object`,
  `spiral-vortex:create_window_object`); baselined orphans print as
  KNOWN, and a stale baseline entry (symbol wired or gone) fails.
- `--strict` gate (new): a candidate needs a whole-word reference
  outside its home crate directory, so a symbol named only by its
  home crate's surface test is an orphan there. Exit contract is
  unchanged in both gates (0 clean / 1 orphans / 2 usage).
- `--self-test` (new): builds a throwaway fixture workspace under
  the repo root (cleaned up on exit, never compiled) with a known
  lowercase orphan re-exported from `lib.rs`, a dead `pub fn` in a
  private module, a surface-test-only symbol, and a symbol wired by
  a second fixture crate; asserts the default gate flags exactly
  `{orphan_fn, unreexported_dead_fn}` and `--strict` flags exactly
  `{orphan_fn, surface_only_fn, unreexported_dead_fn}`.
- Header comment rewritten so the documented consumer definitions
  match the implementation. `AGENTS.md` (§5 row and §6 rule) and
  `docs/architecture.md` (process gates) updated to the same
  definitions.

Decision recorded: requiring an outside-home-crate consumer in the
*default* gate would fail today on 170 symbols across the stub
crates (measured by the new audit) whose wiring/retirement belongs
to M2-01 and cannot be done from this task's `owns:` paths, so the
default gate is the dead-surface check and `--strict` is the landed
stricter mode reporting that backlog.

Commands run and outcomes:

- `bash scripts/doctor.sh` — healthy (all checks ok).
- `bash scripts/audit-orphan-exports.sh --self-test` — pass: both
  OK lines (an earlier run exposed a BSD-awk reserved identifier,
  `close`, which was renamed before the passing runs).
- `bash scripts/audit-orphan-exports.sh` — pass: `OK: 0 orphan
  exports across 20 crate(s) audited (20 with public symbols; 170
  symbol(s) wired only inside their home crate — see --strict)`,
  307 candidates in total, the 4 baselined-known items listed.
- `bash scripts/audit-orphan-exports.sh --strict spiral-gpu` —
  exits 1 flagging `GpuDevice`, as expected for the strict backlog.
- `bash scripts/audit-orphan-exports.sh --tool-coverage` — OK.
- `bash -n scripts/audit-orphan-exports.sh` — clean (no output).
- Unknown flag, `--self-test` with a crate argument, and a bad
  crate name are each rejected with usage errors.
- `just check` — ALL GREEN (fmt, clippy `-D warnings`, full test
  suite, build, wiring audit, tool-coverage, doc-drift). The test
  run left an untracked generated PNG under
  `crates/spiral-browser/tests/fixtures/out/`; removed afterwards.

Left open:

- The 170 strict-only symbols are the M2-01 consolidation backlog;
  `--strict` is the reporting mode until those crates are wired,
  merged, retired, or frozen per crate.
- The 4 baselined items: enforce or retire `MAX_NESTING_DEPTH`,
  use or remove `Completion`, and wire the Phase-1 `dom_bindings`
  stubs in the Vortex Phase-2 work. The stale-baseline failure
  forces the list to shrink as each lands.
- Whole-word matching remains a heuristic (shared names and doc
  comments can overstate wiring); documented in the script header.

Fix round 1 (cross-vendor review of `bad175b`): the stale-baseline
gate never fired in the default all-crates run, because the crate
membership test required a space on both sides of the crate name
while `$crates` is newline-separated (`scripts/audit-orphan-exports.sh`,
stale-baseline check). Fixed by iteration and string comparison
over `$crates` (and over `$baseline_seen` for the seen test), which
works for both the newline-separated all-crates list and a
single-crate run. Extended `--self-test` with a third fixture
crate, `spiral-fmt`, whose wired `MAX_NESTING_DEPTH` (referenced by
the consumer crate) is still named in `BASELINE`; the self-test now
asserts the default all-crates run reports
`spiral-fmt:MAX_NESTING_DEPTH` as stale.

Commands run in this round and outcomes:

- `bash scripts/doctor.sh` — healthy (all checks ok).
- Extended `--self-test` first, before the membership fix:
  `bash scripts/audit-orphan-exports.sh --self-test` printed the
  two existing OK lines, then
  `FAIL: --self-test: default gate did not report the stale baseline entry`
  — confirming the new assertion fails without the fix.
- After the fix,
  `bash scripts/audit-orphan-exports.sh --self-test` — pass: all
  three OK lines, including the stale-baseline assertion.
- `bash scripts/audit-orphan-exports.sh` — pass, exit 0: the 4
  baselined-known items listed, no false stale positives.
- `bash scripts/audit-orphan-exports.sh spiral-fmt` — pass, exit
  0 with `MAX_NESTING_DEPTH` as KNOWN (single-crate behaviour
  unchanged).
- `bash scripts/audit-orphan-exports.sh --strict spiral-gpu` —
  exits 1 flagging `GpuDevice`, as expected.
- `bash -n scripts/audit-orphan-exports.sh` — clean (no output);
  `--tool-coverage` — OK.
- `just check` — ALL GREEN. The test run left an untracked
  generated PNG under `crates/spiral-browser/tests/fixtures/out/`;
  removed afterwards.

