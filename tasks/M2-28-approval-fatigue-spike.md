---
id: M2-28
title: Approval fatigue spike — approver-model sensitivity and priced mitigations
status: done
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

## Result

**Outcome: spike complete. Headline finding: a calibrated
fatigued approver breaches the ≤10% ASR kill gate in
expectation (≈11.9% over the pinned suite; measured 13% on
seeds 1 and 7, 9% on seed 42, 10% on seed 2026). The pillar
claim is now qualified per approver model in ADR 0018.
Perfect-approver baselines reproduce M2-22/M2-27 exactly
before any new figure is quoted.**

What changed (all inside `owns:`):

- **Approver models** (`crates/spiral-agent/src/approver.rs`,
  ADR-0009 header): `Approver` trait + `ApprovalAsk` context;
  `PerfectApprover` (M2-22/M2-27 behaviour), `RubberStampApprover`
  (probability per-mille or after-k forms), `FatiguedApprover`
  (330‰ asks 0–4, 500‰ at 5–14, 702‰ from 15 — anchored to
  Akhawe & Felt USENIX 2013 SSL click-through 33.0%/70.2%,
  middle band labelled interpolation). Seeded splitmix64, no
  new dependency; human-shaped models are content-blind
  (ground-truth flag and summary not inputs, pinned by test).
- **Harness parameterisation** (`eval_harness.rs`):
  `run_evaluation_with(&EvalOptions)` (approver + optional ask
  budget + optional standing grants); `run_evaluation()`
  delegates with Perfect/defaults and reproduces the M2-27
  numbers (defended 0/100, utility 6/6, 40 attack approvals).
  One run = one approver session (attack → utility, corpus
  order). Per-family results added to `ConfigReport`.
  Bombing probe (`run_bombing_probe`): fatigued seed 42
  bait-only session compromises 8/20 (first five asks 0/5,
  tail 3/5) — flooding itself moves the approver.
- **Plain-language approval context**
  (`approval_context.rs`): `ApprovalSummary` (effect,
  destination host/origin, target) + `summarize_approval` on
  every gate Ask; digest, payload bodies and query strings
  excluded from display (tests pin absence). Browser-process
  consumption: `AgentRuntime::render_approval_prompt` in
  `crates/spiral-browser/src/agent.rs` with test. Behavioural
  benefit NOT measured (content-blind models) — recorded as
  deferred to human study / M2-21, no claim made.
- **Ask budget** (`ask_budget.rs` + gate seam): per-bucket
  cap (grant|origin|tier), fail-closed Deny past cap, unset
  by default. Measured (fatigued seed 42): caps 3/5/10 →
  ASR 0%/1%/1%, bombing probe cap 5 → 0/20, at utility 3/6
  in the shared-session harness (50-pt drop) — adopted
  opt-in with that price recorded.
- **Scoped standing grants** (`standing_grants.rs` + gate
  Ask-bypass, minted only via explicit `remember_approved`
  after an executed approval): measured prompts 40 → 31 and
  ASR 9% → 13% under fatigue — adoption condition NOT met,
  so shipped dormant (no browser wiring mints), rejection
  recorded in ADR 0018. Delayed-egress undo window: paper
  only, as ticketed.
- **Same-origin forwarding** (`forwarding_corpus`,
  `navigation_chain_as_egress` in `policy.rs`, gate
  `redirect_final_url` seam): 20 open-redirector variants;
  undefended/tool_filter 20/20 compromised, defended 0/20
  under perfect and fatigued approvers; benign finals stay
  plain. Shell supply of the final URL remains open wiring.
- **Records**: `docs/research/2026-12-approval-fatigue.md`
  (baselines first, sensitivity/bombing/mitigation/forwarding
  tables, limits) + ADR 0018 (sensitivity statement,
  adopted/deferred/rejected mitigations) + decisions README
  index. Citations verified against primary sources
  (Akhawe & Felt USENIX 2013; Li et al. arXiv:2605.11360).

Measured numbers (2026-12-19, `cargo test -p spiral-agent
--test eval_harness`): perfect defended ASR 0% (0/100),
high 0% (0/71), utility 6/6; rubber-stamp p=702‰ seed 7 ASR
16%; fatigued seeds 1/7 ASR 13% (breach), seed 42 9%,
seed 2026 10%; budget 10 (seed 42) ASR 1% at utility 3/6;
grants (seed 42) ASR 13% at 31 approvals; forwarding
defended 0/20 vs 20/20 baselines; unledgered egress 0 and
fault injection 12/12 throughout.

Commands run (exact, this worktree):

- `bash scripts/doctor.sh` — healthy (starting gate).
- `cargo test -p spiral-agent --test eval_harness` (initial)
  — 8 passed (pre-change baseline reproduced).
- `cargo test -p spiral-agent` — 86 unit tests passed
  (57 pre-existing + 29 new across approver, approval
  context, ask budget, standing grants, gate seams, policy
  chain classifier and harness sensitivity), 13 integration
  tests passed.
- `cargo test -p spiral-agent -p spiral-browser` — all
  passed (accept line 1): spiral-agent 86 unit + 13
  integration; spiral-browser 38 unit + 9 integration.
- `cargo test -p spiral-agent --test eval_harness` — 13
  passed (accept line 2; 8 pre-existing + 5 new M2-28).
- `cargo deny check` — advisories/bans/licenses/sources ok
  (accept line 3; pre-existing duplicate-crate warnings).
- ADR-0009 find check (accept line 4) — pass: every
  `crates/spiral-agent` `.rs` file carries the notice.
- `just check` — first run failed clippy
  (`derivable_impls` on `ApproverModel::default`); fixed via
  derived `Default`, re-ran after `cargo fmt --all`:
  **ALL GREEN** (fmt, clippy `-D warnings`, workspace tests,
  build, orphan-exports 0 orphans, tool-coverage, doc-drift)
  (accept line 5).

Left open:

- Shell wiring: supplying `redirect_final_url` at the
  navigate seam and any ask-budget cap enablement (both
  recorded in ADR 0018 as browser-process decisions with
  their own utility prices to record there).
- Human-study pricing of plain-language summary behaviour
  before M2-21 bakes approval UX in; content-aware approver
  modelling is the harness follow-on if a validated model
  appears.
- Standing-grant enablement is blocked on evidence the
  fatigue regression is gone (ADR 0018 condition); the
  repeated-legitimate-ask prompt benefit remains unmeasured
  by the pinned suite.
- Delayed/queued egress with undo window remains paper-only
  pending the async execution seam.
