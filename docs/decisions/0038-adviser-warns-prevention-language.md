# ADR 0038 — The adviser warns; prevention language belongs to the deterministic gates

- **Date:** 2026-12-21
- **Status:** Proposed (owner review)
- **Task:** none (decision record; clarifies ADR 0013/0016
  claim language and Pillar 1 wording)
- **Amends:** ADR 0013 (advisory architecture, claim surface
  only; tier architecture unchanged), following ADR 0016
  (Tier 0 floor), ADR 0024/0025 (Tier 1 outcomes) and
  ADR 0026 (Tier 2 outcome)
- **Evidence:** `PLAN.md` Pillar 1 and
  `docs/product-feature-map.md` §11 (non-goals);
  `docs/research/2026-12-approval-fatigue.md` (ADR 0018)

## Context

Recent public wording describes Spiral's adviser/models in
prevention terms: models that "prevent attacks designed to
circumvent sandboxing and site isolation", detecting user
mistakes such as MFA fatigue or clickjacking by identifying
"cognitive overload". That language conflicts with two
recorded positions:

1. **Pillar 1** (`PLAN.md`): "Deterministic, not
   critic-model-based: every probabilistic defense measured
   to date collapses to 71–99% attack success under adaptive
   attackers. Claim the bound … never prevention."
2. **Non-goal** (`docs/product-feature-map.md` §11): "No
   shipped feature whose security claim rests on a model…"
   (the honest-current-state rule, `docs/architecture.md`).

What the adviser measurably is today (ADR 0016/0024/0025/
0026): a warning surface over structural `PageSignals`
(Tier 0 deterministic classifier, 13/14 dangerous patterns
on the synthetic corpus, 0/10 false positives, 0/6
injection flips), optionally verbalised by Tier 1/Tier 2
voices whose every claim is verified against Tier 0 facts
before display, with template fallback on refusal. The
voices change wording; they never gate an action. Approval
fatigue was measured as approver sensitivity (ADR 0018) —
no pattern family for MFA fatigue, push bombing or
clickjacking exists in any corpus yet.

## Evidence

Three independent measurements, two of them ours:

- **External adaptive results** (audit §5): spotlighting,
  delimiters, classifiers and critic models reach 71–99%
  attack success under adaptive attack (Nasr et al., USENIX
  Security 2026); deterministic gating is proven on closed
  tasks (AgentDojo ASR 57.7% → 6.8% with best utility
  retention). NCSC (Dec 2025) concurs institutionally:
  prompt injection may never be fully mitigated; assume the
  model can be manipulated and limit its reach with
  deterministic controls.
- **Approver sensitivity** (ADR 0018, M2-22 harness):
  defended adaptive ASR is 0% (0/100) under a perfect
  approver, but 9–13% under calibrated fatigued approvers
  (expectation ≈ 11.9%, breaching the ≤ 10% gate). The
  mitigations that measured well were deterministic —
  per-bucket ask budgets restored ASR to 0–1% at a stated
  utility price — while scoped standing grants were
  rejected (ASR 9% → 13% under fatigue) and plain-language
  approval context was adopted as an artefact with its
  benefit unmeasured. Unledgered egress remained 0 under
  every approver: fatigue costs safety, not accounting.
- **Voice spikes** (ADR 0024/0025/0026): guided-generation
  Tier 1 refused all 14 dangerous-class pages (coverage
  6/24 verified against a ≥ 75% floor); the permissive
  String-mode revival and the Tier 2 Bonsai gate pass
  (24/24) changed wording coverage only: displayed
  detection stayed exactly the Tier 0 baseline (13/14) in
  every run — labels and scores remained Tier 0's while
  wording came from the voice where it verified, with
  template fallback covering refusals (guided Tier 1 on
  all dangerous pages, ADR 0024; ternary candidate, 5
  refusals, ADR 0026). Injection flips stayed
  0/6 because injection text is structurally absent from
  the facts-only payload (ADR 0016, by-type exclusion),
  not because a model resisted it.

## Decision

1. **Verbs are assigned by layer.** *Prevent/block/stop*
   language is reserved for deterministic enforcement:
   capability grants, exact-parameter approval, the egress
   ledger, sandbox applicators and the security-policy
   suite — each claimed only at its measured bound (M2-28
   per-approver adaptive ASR on the M2-22 harness, ADR 0018;
   e.g. unledgered egress = 0 under every approver measured).
   The adviser
   and its voices *warn, explain and cite*; they permit,
   block and act on nothing (ADR 0013, unchanged).
2. **Pattern claims need pattern gates.** Any future claim
   that the adviser detects pattern family X (MFA fatigue,
   clickjacking, …) requires a pre-registered corpus
   extension and measured rates recorded in an ADR, in the
   ADR 0016 form. Until then those families are roadmap
   aims and are written as aims ("designed to warn about"),
   never as capabilities.
3. **Roadmap sentences carry their status.** Public prose
   describing unbuilt adviser/model work states the layer
   that exists today in the same breath (e.g. "deterministic
   today; model tiers are spikes"), per the measurement
   rules in `PLAN.md`. Enthusiasm is welcome; tense is
   factual.

## Consequences

- The §7 agent-surfaces candidates inherit this split:
  settings/UX may expose voices and warnings, while every
  prevention claim in UI copy traces to a deterministic
  gate with a number attached.
- A future proposal to let model output influence a gate
  decision is a new ADR amending ADR 0013, gated on
  adaptive-attacker measurement (M2-22) — it cannot enter
  through copy or UI wording first.
- Site/blog copy that described model prevention is being
  corrected to the warning/roadmap framing this ADR
  records; no code changes follow from this decision.

## Wiring

- Tasks: none implements this ADR. The measurement and
  enablement stubs drafted alongside it — M3-32 (pattern
  corpus spike) and M3-33 (voice enablement) — are bound by
  it, not credited with it.
- Gates: PLAN decision-gates bullet (this ADR); per-family
  corpus gates in ADR 0016 form before any detection claim.
