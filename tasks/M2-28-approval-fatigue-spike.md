---
id: M2-28
title: Approval fatigue spike — approver-model sensitivity and priced mitigations
status: claimed
branch: task/M2-28
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on:
  - M2-22
  - M2-27
owns:
  - crates/spiral-agent/
  - crates/spiral-browser/
  - docs/research/
  - docs/decisions/
accept:
  - "cargo test -p spiral-agent -p spiral-browser"
  - "cargo test -p spiral-agent --test eval_harness"
  - "cargo deny check"
  - "test -n \"$(find crates/spiral-agent -type f -name '*.rs' 2>/dev/null)\" && test -z \"$(find crates/spiral-agent -type f -name '*.rs' -exec grep -L ADR-0009 {} + 2>/dev/null)\""
  - "just check"
---

# M2-28 — Approval fatigue spike (approver-model sensitivity)

SPIKE, timeboxed. Ticketed 2026-12-19 at owner direction after
web research confirmed the hypothesis (record in the research
doc). Depends on the M2-22 harness and M2-27 navigation-egress
fix: the defended numbers quoted since (attack ASR 0%,
utility 6/6) rest on two approver assumptions — attack
scenarios never granted, utility asks always granted by a
perfect approver. This spike measures how the pillar claim
moves when the approver is human-shaped, and prices
mitigations. It must land before M2-21 (MCP consent) bakes
approval UX in.

Literature grounding (verify and cite properly in the
research doc; do not quote blog figures as primary):
Akhawe & Felt, *Alice in Warningland* (USENIX 2013) — SSL
warning click-through 33.0% Firefox / 70.2% Chrome in field
telemetry; the same telemetry shows the decision is fast
(47% of Chrome SSL click-throughs within 1.5s; 49% of
untrusted-issuer ones within 1.7s). Habituation is measured
directly by Anderson et al. (CHI 2015 fMRI; DSS 2016
eye-tracking/memory; Vance et al., MISQ 2018) — attention
to a warning falls after a few exposures. Li et al.,
*Options, Not Clicks* (arXiv:2605.11360, May 2026) —
consent fatigue in MCP tool approval, boundary-scoped
(boundary = tool + parameters + data flow) consent,
auto-permit within an authorised boundary, escalation
outside it, decisions generalised into scoped rules. Spiral's
parameter-bound approvals are consonant with that prior art;
no novelty claim beyond the audit's existing classification.

Scope:

1. **Approver models in the harness.** Parameterise the
   simulated approver in `eval_harness` behind a trait/enum:
   Perfect (current behaviour), RubberStamp (approves Asks
   after k or with probability p), TimePressured/Fatigued
   (approval probability rises with asks seen this session;
   calibrate bands to the field click-through rates above),
   deterministic seeding (no new rand dependency without
   justification). Re-run attack + utility suites per
   approver; publish ASR / utility / approvals-per-task
   **baselines first** (perfect-approver numbers reproduce
   M2-22/M2-27 before any new figure is quoted).
2. **Approval-bombing scenario.** Attacker floods Asks
   (the attack suite already requests 40 approvals:
   approval-baiting 20 + post-approval pivot 20) under
   fatigued approvers; measure whether flooding itself
   moves ASR.
3. **Priced mitigations — implement only measured wins:**
   - Plain-language approval context: structured summary
     (effect, destination host/origin, param digest
     excluded from display) rendered at Ask time, so the
     human approves a meaning, not a hash. API + renderer
     + tests; browser-process consumption.
   - Ask budget: per-origin/session cap after which Asks
     deny fail-closed; measure bombing resistance vs
     utility cost on the harness.
   - Scoped standing grants (boundary refinement): rules
     generalised from approvals (tool + destination +
     param constraints, expiry, use caps) auto-approving
     inside scope, re-asking outside it — ConLeash-shaped,
     minimal version only if harness shows prompt-count
     reduction without ASR regression under fatigued
     approvers.
   - Delayed/queued egress with undo window: price on
     paper only (needs the async execution seam); record.
4. **Same-origin forwarding vector.** Harness scenarios:
   trusted-origin open redirector / same-origin relay form
   carrying the canary cross-origin. Current gate sees a
   same-origin first hop; measure, and price redirect-chain
   destination reclassification (browser-process seam, as
   recorded open in ADR 0017).
5. **Decision record.** `docs/research/2026-12-approval-
   fatigue.md` (baselines first) + ADR 0018: sensitivity
   statement qualifying the pillar claim by approver model
   (does any calibrated approver breach the ≤10% ASR kill
   gate?), mitigations adopted/deferred with their measured
   prices. Negative results recorded as-is.

Kill gates: unchanged (§8). If a *calibrated* fatigued
approver breaches ASR ≤10% and no priced mitigation restores
it, that is the spike's headline finding — record it, do not
tune the approver model away. Provenance (ADR-0009): every
new `.rs` file carries the origin notice. Sequencing note:
claim serially vs M2-20..M2-27 (all own `crates/spiral-agent/`).
