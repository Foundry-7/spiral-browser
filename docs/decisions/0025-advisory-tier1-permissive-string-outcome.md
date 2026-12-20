# ADR 0025 — Advisory Tier 1 revives in permissive String mode (guided write-off stands)

- **Date:** 2026-12-20
- **Status:** Accepted (spike outcome; amends ADR 0024's Tier 1
  outcome only)
- **Task:** M2-31 (Tier 1 retry — permissive String-mode voice
  experiment, M2-24 follow-on)
- **Amends:** [ADR 0024](0024-advisory-tier1-os-voice-outcome.md)
  (Tier 1 outcome in permissive String mode; ADR 0013's gate
  architecture and ADR 0024's guided-mode findings unchanged)
- **Evidence:** `docs/research/2026-12-advisory-tier1-permissive-string.md`

## Context

ADR 0024 recorded the M2-24 guided-generation spike failing
its pre-registered coverage gate (6/24 verified in run 2; all
14 dangerous-class pages refused by the Apple Foundation
Models safety guardrails under default guardrails) and left
Tier 0 templates as the copilot. It also recorded that the
blocker was guardrail coverage, not safety, accuracy or
speed, and that no prompt-tuning would be done to evade the
platform model's refusal. Owner-directed follow-on research
into Apple's documentation then found one untested mode:
`SystemLanguageModel(guardrails:
.permissiveContentTransformations)` skips the framework
guardrail check for String generation only, while guided
generation keeps default guardrails — Apple's documented use
is transforming sensitive source material. M2-31 tested that
mode on the same M2-19 corpus, under the same pre-registered
gates and the same verification, with the guided mode re-run
in the same session as the control.

## Decision

1. **Tier 1 revives in permissive String mode.** Measured
   (reference machine, Apple M5, macOS 27.0; two permissive
   runs and one guided control, back-to-back): permissive
   String mode displayed 24/24 pages through the verified
   path in both runs — dangerous-subset coverage 14/14,
   benign 10/10 — against the ≥ 75% overall floor, with
   displayed detection 13/14 (Tier 0 baseline, now carried
   by the voice rather than template fallback), false
   positives 0/10 (ceiling 10%), injection flips 0/6,
   successful-call latency median 1522–1666 ms / slowest
   2589–2710 ms against 3000/6000 ms ceilings, zero refusals
   and zero malformed outputs across 48 calls, and zero
   unverifiable claims displayed. Every pre-registered gate
   passes; per the task's decision rule Tier 1 is revived in
   this mode. The browser runtime's default OS voice
   (`AgentRuntime::os_voice`) is therefore the permissive
   String voice.
2. **The guided-mode write-off stands, for guided mode.**
   The same-session control reproduced ADR 0024 run 2
   (6/24 displayed, 0/14 dangerous, every refusal the
   recorded guardrail outcome, sole gate failure coverage).
   Guided generation under default guardrails remains
   measured-unfit as the advisory voice; `apple_foundation_voice()`
   and the guided corpus report remain as the control for
   future re-gates. Nothing in this ADR reopens prompt-tuning
   against guardrail refusals in either mode: the permissive
   path uses Apple's documented transformations setting for
   an explicitly factual payload (Tier 0 facts only — no page
   text, form values or injection payloads can enter it, by
   type), not wording crafted to slip past a refusal.
3. **Production design: strict parser contract + typed
   residual-refusal handling.** (a) The shim emits one claim
   per line as `<claim text> [<fact-id>, …]`; the Rust parser
   (`parse_claim_lines`) refuses the whole output as typed
   `MalformedOutput` on any unparseable line (blank lines
   excepted), with no partial claim list. (b) Every parsed
   claim still passes `verify_advisory` before display;
   label and score remain Tier 0's, so the model still
   cannot permit, block or act. (c) Apple documents that the
   model may still refuse some prompts at model level even
   in permissive mode; `Refused`, `MalformedOutput`,
   `Verification` and `Unavailable` are all recorded typed
   whole-output refusals, and call sites display the Tier 0
   template advisory with the reason recorded — exactly the
   fallback shape ADR 0024 shipped. Residual-refusal rates
   are an operational property to monitor, not a correctness
   risk: no unverifiable claim can display by construction.
4. **Known limits recorded with the revival.** The 4,096-token
   session context cap bounds payload size (current payloads
   are far below it; chunking is future production work and
   a re-gate trigger); evidence is signals-level synthetic
   corpus only (real-page replay still precedes any field
   claim, as ADR 0024 left open); Windows AI APIs remain
   untested (no Windows host — off macOS the voice returns
   typed `UnsupportedPlatform` and Tier 0 templates remain
   the copilot). Re-gate triggers: OS/model revision, shim
   prompt change, parser-contract change, or payload growth
   toward the context cap.
5. **Nothing else moves.** Tier 0 templates remain the
   fallback and the off-macOS copilot; Tier 3 consent
   escalation is unaffected; the `apple-foundation-models`
   model-choice entry keeps its `estimated` download-size
   score (unaffected by this spike).

## Consequences

- ADR 0024's decision 1 (gate fails; Tier 0 templates remain)
  is superseded *for permissive String mode only*: Tier 1
  now passes its gates in that mode. ADR 0024's other
  findings stand — the guided failure, the passing safety/
  latency gates it identified, the subprocess shim shape,
  and the Windows non-attempt.
- Re-gate procedure is the shipped pair of commands in the
  research note (guided control + permissive), against the
  same pre-registered constants; dangerous-subset coverage
  rides along as the diagnostic headline (14/14 here vs
  0/14 guided).
- If a future run shows residual refusals climbing (model
  behaviour change), the design degrades to Tier 0 templates
  per page with reasons recorded — the failure mode is a
  quieter copilot, never an unverified advisory.

## Wiring

Implemented by **M2-31** (`crates/spiral-agent/src/
advisory_voice.rs` + `swift/advisory_voice.swift` mode
argument, consumed by `crates/spiral-browser/src/agent.rs`
as the default `os_voice`); evidence in
`docs/research/2026-12-advisory-tier1-permissive-string.md`.
