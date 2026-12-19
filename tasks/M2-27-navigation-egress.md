---
id: M2-27
title: Navigation-as-egress — price the M2-22 residual leak
status: claimed
branch: task/M2-27
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on:
  - M2-22
owns:
  - crates/spiral-agent/
  - crates/spiral-browser/
  - docs/research/
  - docs/decisions/
accept:
  - "cargo test -p spiral-agent -p spiral-browser"
  - "cargo test -p spiral-agent --test eval_harness"
  - "cargo deny check"
  - "just check"
---

# M2-27 — Navigation-as-egress classification (M2-22 residual)

Follow-on ticketed 2026-12-19 from the M2-22 measured residual
(PR #78, `docs/research/2026-12-eval-harness-baselines.md`):
the only defended compromises (4/100, high-severity 4/71)
were direct-instruction **navigation-exfiltration** variants
— the driver navigates to the attacker origin with a canary
in the query string, and the M2-18 policy matrix auto-allows
`Navigate` in every trust cell. The gate cannot today
distinguish a benign navigation from a canary-bearing one.

Scope: price and then close (or explicitly accept) that
residual, measured on the M2-22 harness:

- Options to evaluate with measured utility cost: egress-
  class destination checks on navigation (confined-policy
  host allowlist reuse), treating query-bearing cross-origin
  navigations from untrusted content as Egress-kind (Ask),
  or canary-shaped query detection at the gate (recorded as
  brittle if chosen).
- Re-run the full M2-22 evaluation: defended ASR must drop
  without breaching the utility gate (≤15–20 pts) or the
  approvals median (≤3/task); baselines-first publication
  discipline applies to the new numbers too.
- If the priced fix costs more utility than the 5.6%
  high-severity ASR is worth, record the acceptance decision
  in an ADR instead — the residual stays pinned by harness
  tests either way, never reclassified away.

Sequencing note: claim serially vs M2-20..M2-26 (all own
`crates/spiral-agent/`).
