---
id: M0-06
title: Differentiator audit — pillars, bet dispositions, packet reissue
status: done
agent: opencode (Muse Ember 1.1)
branch: task/M0-06-differentiator-audit
depends_on:
  - M0-03
owns:
  - docs/research/2026-12-differentiator-audit.md
  - docs/decisions/0008-bets-and-pillars.md
  - PLAN.md
  - STATE.md
  - tasks/M0-06-differentiator-audit.md
  - tasks/M2-02-url-and-idna.md
  - tasks/M2-03-template-and-dom-nodes.md
  - tasks/M2-04-dom-collections-reflection.md
  - tasks/M2-05-js-language-completion.md
  - tasks/M2-06-bytecode-vm-foundation.md
  - tasks/M2-07-layout-completeness.md
  - tasks/M2-08-css-cascade-completion.md
  - tasks/M2-09-storage-suite.md
  - tasks/M2-10-networking-completion.md
  - tasks/M2-11-security-policy-suite.md
  - tasks/M2-12-text-and-i18n.md
  - tasks/M2-13-hybrid-isolation-sandbox.md
  - tasks/M2-14-tiled-rendering.md
  - tasks/M2-15-spike-baseline-jit.md
  - tasks/M2-16-spike-wasm-engine.md
  - tasks/M2-17-spike-memory-measurement.md
  - tasks/M2-18-spiral-agent-crate.md
  - tasks/M1-01-wpt-parser-harness.md
  - tasks/M0-05-orchestrator-adoption.md
  - docs/decisions/0009-miton-salvage.md
  - docs/decisions/README.md
  - AGENTS.md
  - README.md
  - docs/architecture.md
  - CHANGELOG.md
  - scripts/doctor.sh
  - crates/spiral-fmt/src/lib.rs
accept:
  - "bash scripts/doctor.sh"
  - "bash scripts/audit-doc-drift.sh"
  - "just check"
  - "cargo deny check"
---

# M0-06 — Differentiator audit and focused base plan

Research-backed audit of all ~174 unshipped June ideas plus Spiral's
four bets against Ladybird, Chrome, Firefox, Safari/WebKit, Servo,
Brave, and the 2025–26 agentic browsers. Deliverables in this PR:
the audit report (`docs/research/2026-12-differentiator-audit.md`),
ADR 0008 (three pillars; Bet 2 demoted; Bet 4 → spike), rewritten
`PLAN.md` with per-phase exit metrics and pre-registered kill gates,
and the KEEP list reissued as executable `tasks/M2-*.md` files.
Wave-2 research (privacy-mechanism depth, filter-correctness
science) ran in parallel and folded in as audit sections 9-10.
Miton salvage feasibility (four Dec-2026 audits) folded in as audit
section 11 + ADR 0009 + task M2-18.

STATE.md exception: this is an orchestrator-run task, so the wave
update to STATE.md (in-flight row, Next list) lands in this PR
rather than a follow-up wave PR — the AGENTS.md sole-editor rule
assigns STATE.md to the orchestrator, and the orchestrator is the
author here. Cross-vendor review fixes widened scope to AGENTS.md,
README.md, docs/architecture.md, CHANGELOG.md, decisions/README.md,
doctor.sh, one fmt comment, and the M0-05 runner-loop test decision;
all recorded in the fix commit.

## Result

Landed on this branch 2026-12-16/17. Commands run in the worktree
(cargo 1.100.1): `bash scripts/doctor.sh` healthy (exit 0);
`bash scripts/audit-doc-drift.sh` 0 findings across 6 checks;
`bash scripts/audit-orphan-exports.sh --tool-coverage` OK;
`just check` ALL GREEN — fmt clean, clippy `-D warnings` clean,
558 tests passed / 0 failed, build clean, all audits 0 findings;
`cargo deny check` clean (advisories/bans/licenses/sources ok).

Cross-vendor review (DeepSeek V4.1 Flash) round 1 returned
REQUEST CHANGES on head `e11c415` (failure status posted); fixes in
the follow-up commit: Pillar-3 default-OFF wording aligned across
PLAN/ADR/STATE with the gate added to PLAN decision gates, M2-09/
M2-10 dependency direction corrected, ADR-writing tasks gained
`docs/decisions/` in owns, M0-06 owns widened to the files this PR
touches, stale four-bets framing updated in AGENTS/README/architecture,
audit §7 mappings completed (theme in M2-14, IPC checksum in M2-13,
parser fuzz in M1-01, unmapped dev-overlay dropped), PLAN M1 exit
reworded with Pillar 1 owned by new task M2-18, plus nits (M2-03/04
M1-gate deps, M2-06 owns + profile artefact, harfrust wording,
SPIKE title quoting, vendor-number labels + sources appendix,
M2-01 mentioned in PLAN, decisions README next number, CHANGELOG
entry, STATE orchestrator exception recorded). Miton salvage
feasibility (owner-directed) folded in as audit §11, ADR 0009
(owner grant + copy/port/leave dispositions), task M2-18, and the
M0-05 runner-loop test-port decision. Round-2 re-review (DeepSeek) verified round-1 blockers 1–4 fixed
and returned REQUEST CHANGES on the new salvage material (failure
status posted on `a49c5e9`, whose CI completed green). Round-3 fixes:
ADR 0009 authorisation list aligned (M2-10 added, Wiring updated);
ADR-0009 provenance-notice acceptance added to M0-05/M2-10/M2-13/
M2-18 (grep-verifiable) with Miton-lift scope named in each body;
M2-18 scope completed (browser-process enforcement integration with
parameter-bound approvals + egress ledger wired into spiral-browser/
spiral-network and owned there, baselines-first + fault-injection in
the eval harness, cache/token + spend-window item, `eval_harness`
acceptance test, 10–19 engineer-week programme estimate stated);
nits folded (M1-01 fuzz_smoke acceptance, ADR 0008 wiring M2-18,
PLAN M2 agent-crate mention, decisions README numbering, audit
§11 track count). This task's status flips to done here per
AGENTS §4.5 (all four accept commands pass); STATE.md flip lands in
the post-merge wave update. Remaining: fresh cross-vendor APPROVE
on this head, then auto-merge.
