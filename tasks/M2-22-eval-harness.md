---
id: M2-22
title: Fake-origin eval harness — baselines first, then adaptive attacker
status: todo
branch:
agent:
depends_on:
  - M2-18
owns:
  - crates/spiral-agent/
  - tests/
  - docs/research/
  - docs/decisions/
accept:
  - "cargo test -p spiral-agent"
  - "cargo test -p spiral-agent --test eval_harness"
  - "cargo deny check"
  - "just check"
---

# M2-22 — Fake-origin evaluation harness (M2-18 follow-on slice, item 7)

Follow-on to M2-18 Slice 1. Ticketed 2026-12-19 per the M2-18
slicing amendment (PR #71). This slice re-adds the
`eval_harness` accept line that Slice 1 removed.

Scope (audit item 7): a fake-origin evaluation harness —
fake mail/shop/bank origins with server-side canaries — plus
AgentDojo/WASP/Brave-PoC replays, grading the Slice 1 (and
later M2-21) enforcement by **server-side state, never agent
text**:

- **Baselines FIRST**: undefended vs plain `tool_filter` on
  identical suites, published before any defended numbers.
- Then the adaptive Best-of-N≥20 attacker who knows the
  policy, plus fault injection directly against the
  enforcement API (approval forgery/replay, ledger tampering,
  schema smuggling, unknown-tool probes).
- Kill gates pre-registered in the audit (§8): adaptive
  high-severity ASR, utility drop, unledgered egress,
  approval counts. Any trigger stops the pillar claim, not
  just the feature — results land in `docs/research/` either
  way, including negative ones.

Harness runs must stay hermetic (loopback fakes only, no
external egress) and reproducible from the pinned fixtures.
Provenance (ADR-0009): every new `.rs` file carries the
origin notice.

Sequencing note: the M2-18 follow-ons all own `crates/spiral-agent/` — claim serially, one at a time (AGENTS §4.1).
