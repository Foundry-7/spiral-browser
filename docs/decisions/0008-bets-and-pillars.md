# ADR 0008 — Three pillars; bet dispositions after the differentiator audit

- **Date:** 2026-12-16
- **Status:** Accepted (implemented by the M0-06 task that introduces it)
- **Supersedes:** the four-bets framing in
  `archive/2026-06-pre-consolidation/docs/system_architecture.md`
  (Bets 1–4) and the novelty claims in
  `archive/2026-06-pre-consolidation/docs/audit-sprint-m4.md`
  where they conflict with the audit below.
- **Evidence:** `docs/research/2026-12-differentiator-audit.md`
  (six research tracks: competitive landscape, novelty/prior-art,
  unshipped-packet inventory, agent-safe browsing, memory systems,
  engine technology choices).

## Context

The June 2026 plan rested on four "bets" asserted to be novel.
The December 2026 audit re-verified each against shipped engines
(Chrome, Firefox, Safari/WebKit, Ladybird alpha, Servo, Brave) and
the 2024–2026 literature. Findings: only Bet 1's narrow mechanism
(origin-tagged shared heap + per-origin GC + brand-typed boundaries
in one process) has no shipped-browser equivalent; Bets 2–3 are
known techniques (Hermes/QuickJS/Boa; uBlock-on-Firefox HTML
filtering, Brave adblock-rust); Bet 4 is a known systems technique
(CRIU/Firecracker) with no browser deployment and no Spiral
measurement. Meanwhile the field converged on deterministic,
engine-enforced agent controls (Chrome Origin Sets, Brave isolated
profiles, Edge allowlists, OWASP/NCSC guidance) with no shipped
egress ledger, and Ladybird proved both that process isolation is
now universal table stakes and that interpreter-only JS does not
survive contact with real pages (optimizing JIT, Oct 2026).

## Decision

1. **Three pillars** replace the four-bets framing as Spiral's
   differentiators: (1) agent-safe browsing — capability grants,
   parameter-bound approvals, append-only egress ledger;
   (2) shared-everything memory engine, hybridised with per-site
   process isolation as the default for untrusted web content;
   (3) engine policy filtering — default-OFF until its
   pre-registered conformance/breakage gate passes (audit §10),
   then fail-closed on SRI/CSP-hashed/Signed-Exchange content.
2. **Bet 2 is demoted** from differentiator to engineering posture:
   bytecode+feedback foundation, Cranelift baseline-JIT spike gated
   on measured long-task/profile data.
3. **Bet 4 is a spike** with pre-registered restore/write gates; no
   product commitment until measured.
4. **Per-origin accounting** is scoped honestly: page-exact GC/DOM
   accounting plus an explicit residual bucket driving soft
   budgets. "Exact whole-browser accounting" and hard per-origin
   kills are not claimed.
5. **Security claims discipline:** capability types are internal
   discipline, not a boundary; agent safety claims state the bound
   (grant enforcement + ledger completeness), never prevention of
   prompt injection; adaptive-attacker evaluation is the credibility
   threshold for any such claim.
6. **Packet disposition authority** moves to the audit register
   (`docs/research/2026-12-differentiator-audit.md` §7): the 85
   unshipped June packets plus GAP/backlog ideas are KEEP/DEFER/
   DROP/ORACLE/SPIKE accordingly, KEEPs reissued as `tasks/Mx-*.md`.

## Consequences

- `PLAN.md` is rewritten around the pillars with per-phase exit
  metrics and decision gates (JIT, Wasm embed-vs-own, Bet-1 slope,
  Bet-4 checkpoint).
- Marketing surface (README) may claim only what harnesses measure;
  Bet 2/Bet 4 language is removed from differentiator claims.
- M2 work order is driven by M1 baselines (WPT/Test262 failure
  clusters), not by the archived tracker's sequencing.
- The hybrid isolation consequence: `spiral-sandbox` must implement
  real OS profiles and the browser must gain per-site process
  escalation (M2-13); shared contexts alone are never the default
  for arbitrary web content.

## Wiring

- Tasks: M0-06 (this audit), M1-01…M1-04 (measurement, unchanged),
  M2-02…M2-18 (reissued KEEPs and spikes per audit §7; M2-18 owns Pillar 1, see ADR 0009).
- Gates: pre-registered kill criteria in audit §8; each spike task
  records its go/no-go by ADR amendment or a new ADR.
