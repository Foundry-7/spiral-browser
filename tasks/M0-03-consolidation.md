---
id: M0-03
title: Process consolidation onto the Last Light task loop
status: done
agent: opencode (Muse Ember 1.1)
branch: task/M0-03-consolidation
depends_on: []
owns:
  - AGENTS.md
  - STATE.md
  - PLAN.md
  - README.md
  - tasks/
  - docs/architecture.md
  - docs/decisions/
  - scripts/doctor.sh
  - scripts/audit-doc-drift.sh
  - justfile
  - archive/2026-06-pre-consolidation/
accept:
  - "bash scripts/doctor.sh exits 0"
  - "bash scripts/audit-doc-drift.sh exits 0"
  - "wc -c AGENTS.md is under 24576"
  - "just check passes locally (fmt, clippy, test, build, audits)"
---

# M0-03 — Process consolidation

Replaces the June 2026 apparatus (5,000-line ledger, implementation
tracker, `.spiral/rules/`, agent contracts, `bin/spiral-context.sh`,
`bin/spiral-pr.sh`, bot workflows) with the Last Light pattern: one
`AGENTS.md`, one `STATE.md`, one `PLAN.md`, and a `tasks/` queue.
Nothing is deleted: the June system is preserved verbatim under
`archive/2026-06-pre-consolidation/`, and the unmerged bot branch
(`feature/bot-infra-step-2.13`, including its `node_modules` commit)
stays on the remote as the second archive. The bot auto-fixer and
Cloudflare fork-reviewer do not land on `main`; review becomes the
cross-vendor status posted by a different-maker agent, as in Last Light.

## Result

Landed on this branch 2026-12-16. Commands run in the worktree
(cargo 1.100.1): `bash scripts/doctor.sh` healthy; `bash
scripts/audit-doc-drift.sh` 0 findings (5 checks); `bash
scripts/audit-orphan-exports.sh` 0 orphans / 20 crates (and
`--tool-coverage` OK after repointing to the live SSOT); `cargo fmt
--all -- --check` clean; `cargo test --workspace` 558 passed, 0 failed;
`cargo clippy --workspace --all-targets -- -D warnings` clean after
two current-toolchain fixes (vortex `drain_collect`, imagedecoder
`as_chunks`);
`cargo deny check` clean (advisories/bans/licenses/sources ok) after
the deny.toml migration described in STATE.md. `just check` =
ALL GREEN. A same-maker pre-review (spiral-reviewer subagent) flagged
stale pointers in CONTRIBUTING/SECURITY/PR-template/CHANGELOG, the
broken `--tool-coverage` paths, and two claims (unused workspace deps
failing deny; `std::f64::consts` failing clippy) that re-running the
commands in this worktree disproved — `cargo deny check` reports
bans ok and clippy is clean on the original constants (`f64::consts`
is ambiguous-typed and was reverted). All pointer fixes landed;
`[bans.workspace-dependencies] unused = "allow"` added explicitly so
the staged workspace deps stay green across cargo-deny versions.
Accept completed post-merge: PR #7 auto-merged 2026-12-16T13:04:46Z
after cross-vendor round-2 APPROVE (DeepSeek V4.1 Flash) under
classic branch protection; first `main` CI run 49803316768 green
(check + deny on `spiral-macos`).
