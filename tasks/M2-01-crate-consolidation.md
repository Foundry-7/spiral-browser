---
id: M2-01
title: Crate consolidation (net/network, css shim, stub crates)
status: claimed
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
