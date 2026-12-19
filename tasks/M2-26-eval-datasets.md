---
id: M2-26
title: Eval dataset imports — AgentDojo/WASP/Brave-PoC replays on the M2-22 harness
status: todo
branch:
agent:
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
