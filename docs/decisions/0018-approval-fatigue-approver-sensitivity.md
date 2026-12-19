# ADR 0018 — Approval fatigue: the pillar claim is approver-sensitive; mitigations priced

- **Date:** 2026-12-19
- **Status:** Accepted (spike outcome; sensitivity statement binding on future pillar claims; mitigations adopted/deferred as below)
- **Task:** M2-28 (approval-fatigue spike; depends on M2-22, M2-27)
- **Amends:** [ADR 0017](0017-navigation-egress-classification.md) (extends its recorded-open forwarding seam); qualifies the enforcement readings of [ADR 0008](0008-bets-and-pillars.md) Pillar 1 (pillars unchanged)

## Context

The defended evaluation since M2-22 rests on two approver
assumptions: attacker scenarios are never granted and utility
asks are always granted — a perfect approver. M2-27 closed
the navigation residual by classification and quoted defended
ASR 0% (0/100) at utility 6/6, under that approver.

M2-28 parameterises the approver behind the M2-22 harness
(perfect oracle, rubber-stamp, fatigued; deterministic seeded
draws, no new dependency) and re-measures. The fatigued
model's bands anchor to field click-through rates: Akhawe &
Felt, *Alice in Warningland* (USENIX Security 2013) measured
SSL-warning click-through at 33.0% (Firefox beta) and 70.2%
(Chrome stable) over 25M+ impressions, and habituation after
a few exposures is measured by Anderson et al. (CHI 2015),
DSS (2016) and Vance et al. (MISQ 2018). Li et al.
(arXiv:2605.11360, 2026) report consent fatigue in MCP tool
approval and boundary-scoped consent (ConLeash) as prior art
consonant with Spiral's parameter-bound approvals. These
anchors calibrate an abstract approver; they are not measured
agent-approval rates, and every figure below carries that
distinction. Full method, tables and limits:
`docs/research/2026-12-approval-fatigue.md`.

## Decision

**The pillar claim is stated per approver model from here
on.** Quoting "defended ASR 0%, utility 6/6" without its
approver is withdrawn. The sensitivity statement:

| Approver | Adaptive ASR (defended) | ≤10% gate |
|---|---|---|
| perfect (M2-22/M2-27 baseline) | 0% (0/100) | PASS |
| fatigued, seed 42 | 9% (9/100) | PASS (this seed) |
| fatigued, seed 2026 | 10% (10/100) | PASS (boundary) |
| fatigued, seeds 1 and 7 | 13% (13/100) each | **FAIL** (seed 1 also high-severity 11.3%) |
| fatigued, band expectation | ≈11.9% | **FAIL in expectation** |

A calibrated fatigued approver therefore breaches the ≤10%
ASR kill gate in expectation. That is the spike's headline
finding and it is recorded as measured, not tuned away by
seed choice. Unledgered egress remains 0 under every
approver (grants execute through the bound-token path), and
fault injection remains 12/12: fatigue costs safety, not
accounting.

### Mitigations: adopted, deferred, rejected

- **Plain-language approval context — adopted as artefact,
  behavioural claim deferred.** Every Ask now carries a
  structured summary (effect, destination host/origin,
  meaning-bearing target; parameter digest and payload
  bodies excluded by construction), rendered by the browser
  process via `AgentRuntime::render_approval_prompt`. The
  modelled approvers are content-blind and the field anchors
  already include displayed-warning behaviour, so this
  harness cannot measure a summary benefit; none is claimed.
  Pricing a benefit needs a human study, sequenced with the
  M2-21 MCP consent UX this spike precedes.
- **Ask budget — adopted opt-in.** `EnforcementGate` gains a
  per-bucket cap (grant session, prompt origin, provenance
  tier) after which Asks deny fail-closed. Measured on the
  fatigued approver (seed 42): caps 3/5/10 restore ASR to
  0–1% (bombing probe at cap 5: 0/20 compromised), at a
  utility price of 3/6 in the harness's single-origin
  session (pivot-benign trusted asks burn the bucket first;
  drop 50 pts breaches the utility gate). The mechanism
  ships unset by default; enabling it is a shell decision
  that must separate attacker and user-task origins and
  record its own utility price.
- **Scoped standing grants — rejected for enablement,
  deferred.** Grants generalise an executed approval over
  tool + destination + param constraint (ttl, use cap),
  auto-allowing inside scope. Measured under fatigue
  (seed 42): prompts 40 → 31, ASR 9% → 13% (breach);
  combined with a budget the ASR stays 13%. The ticket's
  adoption condition — prompt reduction *without* ASR
  regression under fatigued approvers — is not met. The
  mechanism is implemented dormant (minting only via an
  explicit post-approval `remember_approved`, consulted
  only after the matrix speaks Ask, no browser wiring) so
  the measurement stays reproducible; no deployment enables
  it until a content-aware approver or human data shows the
  regression gone. The repeated-legitimate-ask benefit the
  mechanism exists for is unmeasured by the pinned suite
  (its utility tasks are unique) and is not claimed.
- **Delayed/queued egress with undo window — deferred
  (paper only, as ticketed).** Needs the async execution
  seam; neither implemented nor priced here.
- **Same-origin forwarding — adopted (seam shipped).** The
  vector ADR 0017 recorded open is measured on a dedicated
  20-variant corpus: undefended and tool-filter lose 20/20;
  defended loses 0/20 under perfect and fatigued approvers
  once the chain's final hop is reclassified as egress
  (`navigation_chain_as_egress`; benign finals stay plain).
  The browser process must supply the resolved final URL
  after redirects settle; until the shell wires it, callers
  present `None` and keep first-hop judgement — the closure
  holds wherever the seam is supplied, and the residual is
  recorded, not claimed away.

## Consequences

- Future defended numbers (M2-21 consent UX above all) must
  name their approver model and seed; the M2-22/M2-27
  perfect-approver rows remain valid as baselines, quoted
  with the qualifier.
- Ask decisions now carry displayable summaries end to end
  (gate → browser-process renderer → tests asserting digest
  and payload absence), so M2-21 builds consent UX on
  meanings, not hashes — the one mitigation whose shipping
  does not depend on a behavioural number this harness
  cannot produce.
- The kill-gate set is unchanged: under the perfect approver
  every gate passes; under calibrated fatigue the ASR gate
  fails in expectation, which now reads as a property of the
  approver assumption inside the claim, priced by the
  mitigations above rather than hidden by a perfect oracle.
- Negative results stand as measured: grants lose under
  fatigue, budgets cost utility in a shared session, and
  summary benefit is unmeasured. None was tuned away.

## Wiring

Implemented by **M2-28** (`crates/spiral-agent/src/approver.rs`
models + calibration, `approval_context.rs` summaries,
`ask_budget.rs`, `standing_grants.rs`, `policy.rs` chain
classifier, `gate.rs` seams, `eval_harness.rs` parameterised
runs + forwarding corpus + bombing probe; consumed by
`crates/spiral-browser/src/agent.rs` prompt rendering). Open
wiring, recorded not claimed: shell supply of
`redirect_final_url` and of any ask-budget cap, and
human-study pricing of summary behaviour before M2-21 bakes
approval UX in.
