---
id: M2-23
title: Cache/token heuristics and spend-window math
status: claimed
branch: task/M2-23
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on:
  - M2-18
owns:
  - crates/spiral-agent/
  - Cargo.toml
  - Cargo.lock
  - deny.toml
  - docs/research/
  - docs/decisions/
accept:
  - "cargo test -p spiral-agent"
  - "cargo deny check"
  - "just check"
---

# M2-23 — Cache/token heuristics + spend windows (M2-18 follow-on slice, item 9)

Follow-on to M2-18 Slice 1. Ticketed 2026-12-19 per the M2-18
slicing amendment (PR #71).

Scope (audit item 9): prompt-cache/token economics over the
M2-18 contracts, re-derived (the Miton harness readers stay
behind, per ADR-0009 dispositions):

- Stable-prefix cache directives and stable/volatile message
  splitting in request shaping for providers that support
  cache breakpoints; per-provider capability gating via
  metadata, never by provider-id string matching.
- Token estimates for budgeting (clearly labelled estimates,
  reconciled against provider `Usage` counters when present).
- Spend-window math (rolling windows, per-grant budgets)
  derived from provider usage counters, with the ledger as
  the audit source; window refusals are agent-visible typed
  errors, never silent truncation of the request.

Kill gates (audit §8) apply per slice. Provenance (ADR-0009):
every new `.rs` file carries the origin notice.

Sequencing note: the M2-18 follow-ons all own `crates/spiral-agent/` — claim serially, one at a time (AGENTS §4.1).
