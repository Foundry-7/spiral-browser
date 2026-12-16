---
id: M0-06
title: Differentiator audit — pillars, bet dispositions, packet reissue
status: claimed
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
science) runs in parallel and amends the audit if it changes any
disposition.

## Result

Recorded on the PR before merge.
