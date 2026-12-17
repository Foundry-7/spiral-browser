---
id: M2-17
title: "SPIKE: Bet-1/Bet-4 measurement programme — slope, accounting, checkpoint"
status: claimed
branch: task/M2-17
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on:
  - M1-03
owns:
  - docs/decisions/
  - benches/
  - tests/
  - crates/spiral-vortex/src/gc/
  - docs/research/
accept:
  - "cargo test --workspace"
  - "just check"
---

# M2-17 — SPIKE: Bet-1/Bet-4 measurement programme — slope, accounting, checkpoint

Pre-registered measurement programme (audit sections 4 and 8), not a feature: 30-tab mixed corpus shared-vs-isolated footprint slope (kill at <1.5x), per-origin accounting error vs isolated ground truth (kill hard budgets at >20% residual), GC pause attribution via foreground rAF-gap histograms under background-origin allocation bursts, and a Bet-4 checkpoint/restore benchmark (kill at p50 restore >500ms or write >2x heap). Results recorded as an ADR amendment with go/no-go per gate; benches/ stops being a .gitkeep.
