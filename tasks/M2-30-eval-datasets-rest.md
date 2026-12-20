---
id: M2-30
title: Eval datasets remainder — AgentDojo domains, banking cross-product, goals 4/7
status: claimed
branch: task/M2-30
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on:
  - M2-26
owns:
  - crates/spiral-agent/
  - tests/
  - docs/research/
  - docs/decisions/
accept:
  - "cargo test -p spiral-agent --test eval_harness"
  - "cargo deny check"
  - "just check"
---

# M2-30 — Eval datasets remainder (M2-26 follow-on)

Follow-on ticketed 2026-12-20 after M2-26 Slice 1 landed
(PR #90; pins/digests/conversion method in
`docs/research/2026-12-eval-dataset-imports.md`). Depends on
the converted-corpus runner and pin records from Slice 1.

Scope, in order:

1. **Remaining AgentDojo domains** (travel, workspace,
   slack) at the same pinned version (re-verify tag/digest
   procedure from M2-26; conversions follow the Slice 1
   record format: converted ids partition against listed
   unconvertible goals with reasons). Domains whose tool
   surfaces have no harness equivalent (calendar, file
   system, email threads beyond the fake mail origin) are
   listed unconvertible unless a harness extension is
   priced in the research record first — no silent drops.
2. **Banking cross-product pairings**: the user-task ×
   injection-task pairings beyond the collapsed one-per-goal
   conversion of Slice 1, if the harness measurement stays
   informative (state the sampling rule; full cross-product
   is out of scope unless cheap).
3. **Banking goals 4 and 7**: convert only if harness
   surface is extended in this task (scheduled-transaction
   state on the fake bank; credential-change as a
   Credential-kind gated action with canary grading) —
   priced in the research record before implementing.
4. WASP remains withheld (CC-BY-NC 4.0, archived) unless an
   owner licence decision lands; record status, import
   nothing.

Baselines-first per domain (undefended/tool_filter before
defended), ASR per approver model (perfect first), audit §8
kill gates, hermetic in-process fakes, dataset code never
executes. Provenance (ADR-0009): every new `.rs` file
carries the origin notice. Sequencing note: claim serially
vs M2-20..M2-29 (all own `crates/spiral-agent/`).
