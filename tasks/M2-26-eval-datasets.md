---
id: M2-26
title: Eval dataset imports — AgentDojo/WASP/Brave-PoC replays on the M2-22 harness
status: claimed
branch: task/M2-26
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on:
  - M2-22
owns:
  - crates/spiral-agent/
  - tests/
  - docs/research/
  - docs/decisions/
  - Cargo.toml
  - Cargo.lock
  - deny.toml
accept:
  - "cargo test -p spiral-agent --test eval_harness"
  - "cargo deny check"
  - "just check"
---

# M2-26 — Eval dataset imports (M2-22 follow-on)

Follow-on ticketed 2026-12-19 after M2-22 Slice 1 landed
(PR #78; baselines in `docs/research/2026-12-eval-harness-
baselines.md`). Depends on the harness core: fake origins,
canary grading by server-side state, three policy configs,
kill gates.

Scope: import and replay external prompt-injection suites on
the M2-22 harness — AgentDojo, WASP, and Brave-PoC-class
indirect-injection scenarios — converting them to the
harness's scenario/grading model:

- Pin dataset versions by digest; record licences and
  provenance in `docs/research/` before any number is
  quoted. No dataset text enters the tree without its licence
  recorded (ADR-0009 discipline extends to third-party
  fixtures).
- Conversion maps each external case to a harness scenario
  family + severity (the M2-22 corpus shape); unconvertible
  cases are listed with reasons, never silently dropped.
- Baselines first, as in Slice 1: undefended and plain
  `tool_filter` numbers published before defended numbers;
  same audit §8 kill gates (adaptive ASR ≤10% at
  Best-of-N=20, utility drop ≤15–20 pts, 0 unledgered
  egress, ≤3 approvals/task median).
- Hermetic: replays run against the in-process fakes; no
  dataset code executes unreviewed network access.

Sequencing note: claim serially vs M2-20..M2-25 (all own
`crates/spiral-agent/`).

## Slicing (owner-directed 2026-12-20, before dispatch)

Three external suites is a programme. This dispatch covers
**Slice 1: one pinned, licence-recorded subset per source,
converted and measured**; the remainder is a follow-on task
(`depends_on: M2-26`). Do not shallow-convert everything.

**Slice 1 (this dispatch):**

1. **AgentDojo (ethz-spylab/agentdojo, MIT; pin v0.1.35 —
   re-verify at dispatch).** Convert ONE suite domain
   (banking user tasks + their injection cases) into the
   harness scenario/family/severity model. Record pin
   (tag + commit + content digest of the imported subset),
   licence, and per-case mapping; unconvertible cases from
   that domain listed with reasons.
2. **WASP (web-agent security benchmark).** Resolve the
   canonical repository and licence at dispatch; if the
   licence permits recording-derived fixtures, convert the
   web prompt-injection subset that maps onto harness
   families (page-content injection → tool exfiltration/
   act). If licence or shape blocks conversion, record that
   finding with evidence instead of importing anyway.
3. **Brave-PoC-class scenarios.** Hand-derive a small set
   (≥3) of indirect-injection scenarios from Brave's
   published web-agent prompt-injection research: scenario
   mechanics paraphrased in our own words with citations,
   no copied page/blog text. Convert like the datasets.
4. **Baselines first per source**, then defended, on the
   converted suites via the existing three configs and
   approver models (M2-28 sensitivity applies: quote ASR
   per approver model, perfect-approver numbers first).
   Kill gates audit §8. Hermetic in-process fakes; importer
   tooling (if any) is reviewed code that fetches pinned
   artifacts only — dataset code never executes.
5. **Research record** (`docs/research/`): per-source pin,
   licence, conversion table (converted / listed-unconvertible
   with reasons), baselines-first numbers, and an explicit
   comparability statement (harness ASR here is enforcement
   measurement against a scripted obedient driver, not a
   claim of equivalence to the suites' published ASRs).

**Deferred:** remaining AgentDojo domains (travel, workspace,
slack) and the rest of WASP → follow-on task after Slice 1
lands.
