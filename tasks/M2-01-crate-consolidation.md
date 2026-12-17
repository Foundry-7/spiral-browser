---
id: M2-01
title: Crate consolidation (net/network, css shim, stub crates)
status: done
branch: task/M2-01
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on:
  - M1-03
owns:
  - crates/spiral-net/
  - crates/spiral-network/
  - crates/spiral-css/
  - crates/spiral-gpu/
  - crates/spiral-ui/
  - crates/spiral-paint/
  - crates/spiral-gyre/Cargo.toml
  - crates/spiral-gyre/src/
  - crates/spiral-browser/Cargo.toml
  - crates/spiral-core/src/lib.rs
  - crates/spiral-render/Cargo.toml
  - Cargo.toml
  - Cargo.lock
  - docs/decisions/0010-crate-consolidation.md
  - docs/architecture.md
  - AGENTS.md
accept:
  - "cargo test --workspace"
  - "for c in spiral-net spiral-network spiral-css spiral-gpu spiral-ui spiral-paint; do if [ -d crates/$c ]; then bash scripts/audit-orphan-exports.sh --strict $c || exit 1; fi; done; true"
  - "just check"
---

# M2-01 — Crate consolidation

Candidates identified by the December 2026 audit: `spiral-net` (TLS/DNS
types) vs `spiral-network` (HTTP stub) overlap; `spiral-css` is a
deprecated shim kept only so Gyre needn't change imports; `spiral-gpu`
(49-line lib), `spiral-ui`, and `spiral-paint` are sub-200-line crates
whose public surfaces are currently justified by surface tests rather
than consumers. Decide per crate — merge, retire, or freeze behind an
explicit "Phase M3" note — and record it as an ADR in `docs/decisions/`.
Sequenced after M1-03 because the vertical slice reveals which seams
the real pipeline actually needs.

## Deliverable shape (binding)

- **ADR first, in this PR.** New `docs/decisions/0010-crate-consolidation.md`
  records, per candidate crate (`spiral-net`, `spiral-network`,
  `spiral-css`, `spiral-gpu`, `spiral-ui`, `spiral-paint`), a
  merge / retire / freeze decision with rationale tied to the
  vertical-slice seams and to measured `--strict` evidence (run the
  audit first; cite its per-crate orphan counts in the ADR). The
  implementation in this PR then follows the ADR exactly; any
  deviation is recorded in the ADR or the Result, not silently.
- **Strict gate green for the candidate crates at hand-in.** The
  accept loop runs `audit-orphan-exports.sh --strict <crate>` for
  each of the six candidates that still exists (a retired crate's
  directory is gone, so its check is discharged by absence from
  the workspace, verifiable in review). Today's strict counts for
  the candidates are: spiral-net 1, spiral-network 2, spiral-css 0,
  spiral-gpu 1, spiral-ui 1, spiral-paint 0 (174 workspace-wide,
  169 of them in non-candidate crates). That remainder is the
  documented backlog for those crates' owning M2 tasks, not this
  task's gate; this rescoping supersedes M1-04's assignment of the
  whole strict backlog to M2-01, and AGENTS.md /
  docs/architecture.md are updated in this glue PR to match.
  Achieve the candidate zeros honestly by the ADR's
  means — merge, retire, wire to a real consumer, or reduce the
  surface (e.g. `pub(crate)` internals for a frozen crate) — never
  by adding token references, surface-test-only uses, or blanket
  baseline entries. "Freeze" therefore means: the crate
  directory/types stay for Phase M3 behind an explicit note, but
  it exposes no unconsumed public surface. Default-gate baseline
  entries that become stale (symbol wired/merged/retired) are
  removed in the same PR.
- **Graph stays honest.** Dependency direction remains down-only
  toward `spiral-core`; any new edge needs its justification in
  the ADR. Workspace membership changes (retired crates) land in
  root `Cargo.toml`/`Cargo.lock` in this PR.
- **Docs follow.** `AGENTS.md` stack table and
  `docs/architecture.md` diagram/rows updated in the same PR to
  the consolidated graph (no stale rows for retired crates).
- All scratch stays inside the worktree under `.agent/`; never /tmp.
  No STATE.md edits (orchestrator wave update records the outcome).

## Result

ADR first: `docs/decisions/0010-crate-consolidation.md` records a
per-crate decision from measured `--strict` evidence (run before
any change: spiral-net 1 `TlsConfig`, spiral-network 2
`HttpClient`/`HttpResponse`, spiral-css 0, spiral-gpu 1
`GpuDevice`, spiral-ui 1 `BrowserUi`, spiral-paint 0; 174
workspace-wide). Implementation follows the ADR exactly:

- `spiral-net` (merge contracts down): `Resolver` trait moved to
  `spiral-core` (ADR 0005 pattern), re-exported as
  `spiral_net::Resolver`; `DnsResolver` stays. Dead `TlsConfig`
  deleted with its surface test.
- `spiral-network` (merge contracts down): `HttpResponse` moved
  to `spiral-core`, re-exported as `spiral_network::HttpResponse`;
  legacy duplicate `HttpClient` deleted with its unit/integration
  tests. Colocated core tests cover the moved constructors and
  the `Resolver` generic-bound pattern.
- `spiral-gpu` (retire): crate directory, workspace member/dep,
  and `spiral-render`'s unused dependency removed.
- `spiral-ui` (freeze): types dropped to `pub(crate)` behind an
  explicit Phase-M3/ADR-0010 note (`dead_code` allows are the
  documented freeze mechanism), surface integration test removed,
  `spiral-browser`'s unused dependency removed.
- `spiral-paint` (retain, recorded deviation from the
  merge/retire/freeze labels): already strict-green and live on
  both slice seams; unchanged.
- Docs: `AGENTS.md` stack table and `docs/architecture.md`
  crate rows updated (gpu row removed, no stale rows); root
  `Cargo.toml`/`Cargo.lock` regenerated (19 member crates).

Recorded deviation — `spiral-css` frozen, not retired: Gyre's
production `src/` migrated to `spiral-fmt` and `spiral-css` is
now a dev-dependency of Gyre only, narrowed to the
`CssParser`/`Stylesheet` surface, because
`crates/spiral-gyre/tests/` (outside this task's `owns:`) still
imports the shim. Retiring the crate together with migrating
those two test files is the follow-up for the task that next
owns that directory (recorded in ADR 0010 decision 3).

Commands run and outcomes:

- `bash scripts/doctor.sh` — healthy (all checks ok).
- `bash scripts/audit-orphan-exports.sh --strict` (before changes)
  — FAIL as expected: 174 orphans; candidate counts as cited in
  the ADR.
- `cargo test -p spiral-core -p spiral-net -p spiral-network
  -p spiral-gyre -p spiral-css -p spiral-ui -p spiral-render
  -p spiral-browser` — pass after fixes (first run caught a
  `never_loop`/waker-helper issue in the new core test, fixed by
  single-poll with `Waker::noop()`; a transient unresolved
  `spiral_css` in Gyre tests was fixed by the dev-dependency
  bridge above, without editing files outside `owns:`).
- `cargo test --workspace` — PASS: every suite `ok`, 0 failed.
- Strict accept loop (`for c in spiral-net spiral-network
  spiral-css spiral-gpu spiral-ui spiral-paint; do ... done`) —
  PASS: spiral-net OK (2 symbols), spiral-network OK (2),
  spiral-css OK (2), spiral-gpu absent (retired), spiral-ui
  (no candidates) OK, spiral-paint OK (4).
- `just check` — ALL GREEN (first run failed `cargo fmt --check`
  on import ordering in touched files; fixed with
  `cargo fmt --all`, then clippy `-D warnings` caught the waker
  helper above; final run green including default orphan audit
  over 19 crates and doc-drift 0 findings).

Left open: the `spiral-css` retirement follow-up above; the
non-candidate `--strict` backlog (170 symbols wired only inside
their home crate per the final `just check` audit line) remains
with the owning M2 tasks; `README.md`'s crate list still names
the retired `spiral-gpu` stub (outside `owns:`; wave update).
