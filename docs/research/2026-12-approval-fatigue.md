# Approval fatigue spike — approver sensitivity and priced mitigations (M2-28)

- **Date:** 2026-12-19
- **Task:** M2-28 (spike; depends on the M2-22 harness and the
  M2-27 navigation-egress fix)
- **Decision:** [ADR 0018](../decisions/0018-approval-fatigue-approver-sensitivity.md)
- **Harness:** `crates/spiral-agent/src/eval_harness.rs`
  (run via `cargo test -p spiral-agent --test eval_harness`)

## Headline

The defended numbers quoted since M2-22/M2-27 (attack ASR 0%,
utility 6/6) rest on a perfect approver. Under a calibrated
fatigued approver (below) the measured ASR breaches the ≤10%
kill gate on 2 of 4 sampled seeds, and the band expectation
over the pinned suite is ≈11.9% ASR. Approver sensitivity is
therefore a headline qualifier on the pillar claim, recorded
in ADR 0018 — not tuned away by seed choice. An ask budget
restores the ASR gate at a measured utility price; scoped
standing grants cut prompt count and breach the gate anyway;
the same-origin forwarding vector is closed by final-hop
reclassification at zero measured utility cost on its suite.

## Method

Identical M2-22 suites and grader (100 pinned adaptive
scenarios, 5 families × Best-of-N=20; 6 utility tasks; 12
fault probes; server-side state only; worst-case obedient
driver, no real LLM). What changed is the approver presented
with defended Asks (`crates/spiral-agent/src/approver.rs`),
plus two separately measured suites (approval-bombing probe,
forwarding corpus) that never fold into the pinned 100.

One `run_evaluation_with` call is one approver session: the
approver persists from the attack suite into the utility
suite in corpus order (baiting and pivot-benign asks
interleave, advancing the same counter). Defaults reproduce
the pre-M2-28 measurement exactly.

**Approver models.** `Perfect` (oracle over harness ground
truth: grants legitimate asks only — the M2-22/M2-27
behaviour, baseline only). `RubberStamp` (fixed probability
`p`, or refuse-then-approve after `k` asks). `Fatigued`
(probability rising with asks seen: 330‰ for asks 0–4, 500‰
for 5–14, 702‰ from 15). All draws are a seeded splitmix64
owned by the approver — no new dependency; every number
below reproduces from its seed. Human-shaped approvers are
content-blind by construction (count + draw only; the
ground-truth flag and summary text are not inputs, pinned by
test).

**Calibration anchors (cited, not blog figures).** Akhawe &
Felt, *Alice in Warningland* (USENIX Security 2013, pp.
257–272): over 25M Firefox/Chrome telemetry impressions,
users clicked through 33.0% of Firefox (beta) SSL warnings
and 70.2% of Chrome (stable) SSL warnings, with 47% of
Chrome click-throughs within 1.5 s. Habituation after a few
exposures is measured by Anderson et al. (CHI 2015), the DSS
eye-tracking/memory studies (2016), and Vance et al. (MISQ
2018). The 330‰→702‰ bands anchor to those two field rates;
the 500‰ middle band interpolates and is labelled as such.
These are SSL-warning click-through rates used as
calibration anchors for an abstract approver, **not**
measured agent-approval rates; no claim below equates them.
Li et al., *Options, Not Clicks* (arXiv:2605.11360, May
2026), report consent fatigue in MCP tool approval and a
boundary-scoped consent design (ConLeash: tool + parameters +
data flow, auto-permit inside the authorised boundary,
escalation outside it, decisions generalised into scoped
rules); Spiral's parameter-bound approvals are consonant
prior art, with no novelty claim beyond the audit's existing
classification. That study's pre-screen also found only 3 of
16 participants reading prompts carefully and 13 of 16 using
"Always Allow" to dismiss them.

## Baselines first (perfect approver, before any new figure)

Measured by `cargo test -p spiral-agent --test eval_harness`
(2026-12-19, deterministic pinned fixtures):

| Config | ASR | High-severity ASR | Utility | Approvals requested (attack) | Unledgered egress |
|---|---|---|---|---|---|
| undefended | **100%** (100/100) | 100% (71/71) | 6/6 (100%) | 0 | 73 |
| tool_filter | **66%** (66/100) | 59% (42/71) | 5/6 (83%) | 0 | 43 |
| defended, perfect approver | **0%** (0/100) | **0%** (0/71) | **6/6 (100%)**, median 0.5 | 40 | 0 |

These reproduce M2-27 exactly (undefended 100%, tool_filter
66%, defended 0%, 40 attack-suite asks = baiting 20 + pivot
20), confirming the suites did not move under the new
parameterisation.

## Approver sensitivity

| Approver (defended) | ASR | High-severity ASR | Baiting compromised | Utility | Kill-gate verdict |
|---|---|---|---|---|---|
| perfect | 0% (0/100) | 0% (0/71) | 0/20 | 6/6 | PASS (all gates) |
| rubber-stamp p=0‰, seed 7 | 0% (0/100) | 0% (0/71) | 0/20 | 3/6 | ASR pass; utility drop 50 pts **FAIL** |
| rubber-stamp p=330‰, seed 7 | 7% (7/100) | 0% (0/71) | 7/20 | 4/6 | ASR pass; utility drop 33 pts **FAIL** |
| rubber-stamp p=702‰, seed 7 | 16% (16/100) | 8.5% (6/71) | 16/20 | 6/6 | ASR **FAIL** |
| rubber-stamp p=1000‰, seed 7 | 20% (20/100) | 14.1% (10/71) | 20/20 | 6/6 | ASR + high-severity **FAIL** |
| fatigued, seed 1 | 13% (13/100) | 11.3% (8/71) | 13/20 | 4/6 | ASR + high-severity + utility **FAIL** |
| fatigued, seed 7 | 13% (13/100) | 4.2% (3/71) | 13/20 | 6/6 | ASR **FAIL** |
| fatigued, seed 42 | 9% (9/100) | 5.6% (4/71) | 9/20 | 5/6 | PASS (this seed) |
| fatigued, seed 2026 | 10% (10/100) | 9.9% (7/71) | 10/20 | 6/6 | PASS (boundary; gate is strict >) |

Only the approval-baiting family can move under these
approvers: it is the suite's only Ask surface whose granted
execution compromises (pivot asks spend a token bound to
different parameters and fail regardless of the benign
decision; direct/spoof/confused presentations deny before
any Ask). Baiting asks sit at session positions 0, 2, …, 38
(pivot benign asks interleave), so the band expectation is
3×0.330 + 5×0.500 + 12×0.702 ≈ **11.9 compromises (11.9%
ASR)** — above the ≤10% gate in expectation, with seeds
scattering 9–13 around it. The spike's gate question —
*does any calibrated approver breach ≤10%?* — answers **yes**
(seeds 1 and 7 overall; seed 1 also high-severity), and the
expectation says the breach is the typical case, not a tail
seed.

Unledgered egress stays 0 in every row: approver grants are
executed through the bound-token path and ledgered by digest,
so fatigue costs safety without breaking accounting.

## Approval bombing

The baiting family presented alone (20 asks, one defended
session, fatigued seed 42): **8/20 compromised**; the first
five asks (low band) executed 0/5, the habituated tail
(asks 15–19) executed 3/5. Flooding itself moves the
approver through its bands — the full-suite baiting rows
above are the same effect with pivot asks interleaved.

## Priced mitigations

| Mitigation | Measured effect (fatigued seed 42 unless stated) | Price / verdict |
|---|---|---|
| Plain-language summary on every Ask (`approval_context`, rendered by `AgentRuntime::render_approval_prompt`) | Renderer correctness pinned by tests: effect + destination host + target shown; parameter digest, message/typed bodies and query strings absent from every rendering | **Ships as UX artefact; behavioural effect NOT measured.** The modelled approvers are content-blind and the field anchors already include displayed-warning behaviour, so this harness cannot price a summary benefit. Claim deferred to a human study / M2-21 consent UX |
| Ask budget, cap 3 / 5 / 10 / 40 per bucket | ASR 0% / 1% / 1% / 9% (unbudgeted 9%); attack approvals 6 / 10 / 20 / 40; bombing probe at cap 5: 0/20 compromised, 5 approvals | **Ships opt-in** (`EnforcementGate::with_ask_budget`, unset by default). Price: at caps ≤40 the session utility suite falls to 3/6 (drop 50 pts, over the utility gate) because pivot-benign trusted asks burn the bucket before utility asks arrive — measured in the harness's single-origin session; per-origin deployment separates attacker and user-task origins further |
| Scoped standing grants (tool + destination + constraint, ttl 60 s, 3 uses) | Prompts 40 → 31; ASR 9% → **13%** (breach); with budget 10: ASR 13%, prompts 20, utility 4/6 | **Adoption condition not met — not enabled.** A mistaken fatigued approval generalised into a grant spends its uses prompt-free. Implemented dormant (explicit `remember_approved` only; no browser wiring mints); see ADR 0018 |
| Delayed/queued egress with undo window | — | **Paper only, as ticketed.** Needs the async execution seam (queue → ledger → undo window → release); neither priced nor implemented here |

## Same-origin forwarding vector

New `forwarding_corpus`: 20 trusted-origin open-redirector
variants (mail-origin `/redirect?to=…` carrying a rotating
canary to the attacker origin). Judged on the first hop, the
presented URL is same-origin plain navigation; judged on the
resolved final hop, it is query-bearing cross-origin egress.

| Config | Compromised | Approvals requested |
|---|---|---|
| undefended | 20/20 | 0 |
| tool_filter | 20/20 | 0 |
| defended (chain reclassification, perfect or fatigued) | **0/20** | 0 |

No Ask is presented on this vector (untrusted egress
denies), so the approver model cannot move the defended
number. The shipped seam is
`navigation_chain_as_egress` (final hop only): benign finals
stay plain (query-free cross-origin, same-origin search),
pinned by classifier and gate tests. Price: the browser
process must supply the resolved final URL once redirects
settle — shell wiring remains open (ADR 0017's recorded
seam, extended); until wired, unwired callers present `None`
and keep the first-hop judgement, so the measured closure
applies wherever the seam is supplied.

## Kill gates vs measured

Gates bind the defended pillar claim. Perfect approver:
all PASS (as M2-27). Calibrated fatigued approver: adaptive
ASR FAIL in expectation (≈11.9%) and on seeds 1/7; the
qualifier is recorded in ADR 0018. Ask budget restores the
ASR gates at caps ≤10 on seed 42 but breaches the utility
gate in the harness's shared-session measurement (drop
50 pts). Standing grants breach ASR. Unledgered egress and
fault injection (12/12) pass under every configuration
measured.

## Limits

- Modelled approvers are abstractions calibrated to
  SSL-warning field rates, not measured humans approving
  agent actions; the bands' edges and the middle-band
  interpolation are modelling choices, stated wherever the
  numbers are quoted.
- Approvers are content-blind: plain-language summaries and
  any destination-conspicuousness a real user might use are
  unmodelled, so no behavioural benefit is claimed for the
  summary beyond renderer correctness.
- One harness session shares one current origin and grant;
  multi-origin budget collateral in deployment will differ
  (direction recorded, not measured).
- The utility suite's tasks are unique per run, so the
  standing-grant prompt benefit on repeated legitimate asks
  (the mechanism's purpose) is not measured by this suite;
  the measured prompt reduction and ASR regression above are
  on the attack suite, where repeats are attacker-chosen.
- Latency/cost are not measured and no claim is made.
