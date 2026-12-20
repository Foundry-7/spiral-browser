---
id: M2-25
title: Advisory Tier 2 spike — Bonsai 1-bit/ternary component evaluation
status: claimed
branch: task/M2-25
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on:
  - M2-19
owns:
  - crates/spiral-agent/
  - crates/spiral-browser/
  - Cargo.toml
  - Cargo.lock
  - deny.toml
  - docs/research/
  - docs/decisions/
accept:
  - "cargo test -p spiral-agent -p spiral-browser"
  - "cargo deny check"
  - "just check"
---

# M2-25 — Advisory Tier 2 spike (ADR 0013, deferred from M2-19)

Follow-on spike ticketed 2026-12-19 after M2-19 Slice 1 landed
(PR #75; ADR 0016). Depends on the Tier 0 floor and the
Tier 3 consent core (facts-only payload contract).

Scope (ADR 0013 Tier 2): evaluate pinned native-trained
1-bit/ternary Bonsai downloads — 1-bit 4B (0.57 GB), ternary
4B (~0.95 GB), 1-bit 8B (1.15 GB), Apache 2.0 — through
llama.cpp behind the M2-18 provider trait:

- **Component download only, never bundled** in the installer
  (M2-19 research note, ADR 0013). Pinned digests; licence
  re-verified at spike time.
- Re-verify upstream status at spike time: 1-bit GGUF on
  upstream llama.cpp; ternary Q2_0 needed PrismML's fork at
  last check (2026-12-18 notes) — record which runtime runs
  what, and what a fork dependency would cost.
- Same gates as Tier 1: beat the Tier 0 baseline by a
  recorded margin at the false-positive ceiling, injection
  corpus must not flip verdicts, every claim verified
  against Tier 0 facts, latency/cost per page measured.
  Research basis: instruction following survives compression
  best, knowledge degrades most — the facts-first design
  carries knowledge deterministically, the model verbalises.
- Falcon-E (custom licence, English-only) and LFM
  (revenue-capped licence) remain excluded as defaults.

Gate failure → Tier 0 templates only (or Tier 1 if M2-24
passed), recorded as an ADR 0013 amendment. Provenance
(ADR-0009): every new `.rs` file carries the origin notice.
Sequencing note: claim serially vs M2-20..M2-24 (all own
`crates/spiral-agent/`).
