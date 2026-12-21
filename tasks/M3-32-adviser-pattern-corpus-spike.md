---
id: M3-32
title: Adviser pattern corpus extension — approval-reflex patterns (measurement spike)
status: todo
branch:
agent:
depends_on:
  - M2-22
  - M2-26
owns:
  - crates/spiral-agent/
  - docs/research/
  - docs/decisions/
  - tasks/M3-32-adviser-pattern-corpus-spike.md
accept:
  - "cargo test -p spiral-agent"
  - "cargo test -p spiral-agent --test eval_harness"
  - "bash scripts/audit-doc-drift.sh"
  - "just check"
---

# M3-32 — Adviser pattern corpus extension (measurement spike)

Public roadmap wording (owner blog, 2026-12-21) names approval-
reflex patterns — MFA-fatigue-style requests, push-bombing-style
repeated consent prompts, clickjacking-style disguised consent —
as adviser aims. ADR 0038 bars stating them as capabilities
without per-family corpus gates, and ADR 0016 fixed the Tier 0
input contract (`PageSignals`: hosts, booleans, counts, enums,
ages — no form values, no free page text, by type). This spike
answers the question that must come first: **can that contract
represent these patterns at all, and if so, how well does the
Tier 0 classifier measure on them?**

Claimed only through the `STATE.md` §Next wave queue
(ADR 0033); this ticket does not jump integration waves and is
not a Gate M3 criterion.

**Scope:** define the three candidate pattern families in
signals-contract terms; extend the synthetic corpus following
the M2-19/M2-26 method (self-contained first, real-page replay
datasets separate); pre-register the ADR 0016 gate constants
(dangerous detection ≥ 75%, benign false positives ≤ 10%,
injection flips = 0, citation coverage = 100%) and measure
Tier 0 only. Record per-family go/no-go in an ADR with the
fallback kept named (generic consent warnings) on no-go, per
the JIT/Wasmtime precedent (ADR 0014/0015).

**Non-scope:** model voices (Tier 1/2 measure wording, not
detection); mitigations implementation (ADR 0018's priced list
is a separate follow-on task if this spike goes); any product
or site claim beyond the ADR's recorded numbers.

**Exit:** research doc with method, corpus counts and measured
rates per family + decision ADR. A no-go is a successful
outcome for this spike.

## Reachability

Spike only: corpus and classifier live in `spiral-agent` behind
the M2-22 eval harness (`cargo test -p spiral-agent --test
eval_harness`); no binary call path is wired by this task. If
the spike goes, the wiring task that reaches it from the binary
is a follow-on filed from the decision ADR, not this ticket.
