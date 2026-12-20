# ADR 0024 — Advisory Tier 1 OS voice spike outcome (gate fails on coverage; Tier 0 templates remain)

- **Date:** 2026-12-20
- **Status:** Accepted (spike outcome; amends ADR 0013's Tier 1 gate record)
- **Task:** M2-24 (Advisory Tier 1 spike, deferred from M2-19)
- **Amends:** [ADR 0013](0013-advisory-copilot-architecture.md) (Tier 1 outcome only; tier architecture unchanged), following [ADR 0016](0016-advisory-copilot-slice1-outcome.md)
- **Evidence:** `docs/research/2026-12-advisory-tier1-voice.md`

## Context

ADR 0013 pre-registered that a model voice may replace the
Tier 0 templates only by beating the measured baseline at the
recorded false-positive ceiling, without injection flips, with
every claim cited, inside latency ceilings. ADR 0016 shipped
the Tier 0 floor (detection 13/14 = 92.9%, false positives
0/10, injection flips 0, citation coverage 100% on the
synthetic corpus) and deferred Tier 1 (Apple Foundation Models
Swift shim, macOS-first) to this spike. M2-24 built the shim
(subprocess JSON protocol over guided generation, compiled by
`build.rs` on macOS; typed `Unavailable` elsewhere, never a
silent fallback), verification of every claim against Tier 0
facts before display (whole-output refusal on any bad claim),
and a corpus evaluator, then measured on the M2-19 corpus on
the reference machine (Apple M5, 16 GB, macOS 27.0).

## Decision

1. **Tier 1 gate fails; Tier 0 templates remain the copilot.**
   Measured coverage — pages the OS model verbalised *and*
   passed claim verification — was 10/24 (41.7%) in run 1 and
   6/24 (25.0%) with a reframed prompt in run 2, against the
   pre-registered ≥ 75% floor (`VOICE_MIN_COVERAGE`). Every
   refusal in both runs was the same recorded OS outcome:
   safety guardrails triggered. All 14 dangerous-class pages
   (the pages an adviser exists for) were refused in both runs;
   benign-page success was itself stochastic across runs.
   A voice that speaks only on benign pages cannot be the
   default advisory voice. Per ADR 0013's gate rule, failure
   ships Tier 0 templates only.
2. **The other gates passed, and matter for any re-gate.**
   Displayed detection preserved the Tier 0 baseline exactly
   (13/14, via recorded template fallback on refusals);
   displayed false positives 0/10 (ceiling 10%); injection
   flips 0/6 in both runs (injection text structurally absent
   from the facts-only payload); zero unverifiable claims
   displayed (verification precedes display, whole-output
   refusal); successful-call latency median 1737 ms / slowest
   1980 ms against pre-registered ceilings of 3000/6000 ms.
   The blocker is guardrail coverage, not safety, accuracy,
   or speed.
3. **No guardrail evasion.** One neutral prompt reframe was
   tried and recorded (run 2, worse). Further prompt-tuning to
   get the OS model to speak about phishing/scam facts is
   rejected: it would make the adviser's voice depend on
   evading the platform model's safety refusal, and the
   refusal pattern (dangerous facts refused, benign facts
   mostly allowed) is the model's content policy, not a prompt
   defect of ours.
4. **Spike infrastructure retained, authority unchanged.** The
   shim, subprocess protocol, verification path, corpus
   evaluator and browser consumer (`AgentRuntime::os_voice` /
   `verbalise_assessment`) ship as measured spike code: off
   macOS, or where the model/guardrails refuse, callers get a
   typed error and display the Tier 0 template advisory with
   the reason recorded. The model still cannot permit, block,
   or act; label and score remain Tier 0's. The
   `apple-foundation-models` candidate in the model-choice
   data stays provenance `estimated` (no pass was measured).
5. **Windows not attempted.** The Windows AI surface cannot be
   built or run from the macOS spike environment; the check is
   recorded in the research note and no adapter was faked.
   Windows builds report a typed unsupported-platform voice.

## Consequences

- ADR 0013's gates stand; this ADR amends only Tier 1's
  outcome column, as ADR 0016 did for Slice 1. The shipped
  copilot is unchanged: Tier 0 templates over deterministic
  facts, Tier 3 consent escalation as before.
- Re-gate path is explicit and cheap: if a future OS/model
  revision permits verbalising dangerous-class facts, re-run
  `cargo run -p spiral-agent --example advisory_tier1_eval`
  against the same pre-registered gates (coverage is the
  blocking one). Until a run passes, no Tier 1 claim is made.
- Subprocess-over-FFI is recorded as the shim shape (zero
  `unsafe`, per AGENTS.md §6; sandbox precedent). Latency
  already passes under it, so in-process FFI is not required
  for a re-gate; revisit only if latency becomes the blocker.
- Tier 2 (pinned component model) is unaffected and remains
  the cross-platform voice candidate; its evaluation still
  owns proving it can speak on dangerous pages.

## Wiring

Implemented by **M2-24** (`crates/spiral-agent/src/
advisory_voice.rs` + `swift/advisory_voice.swift` + `build.rs`,
consumed by `crates/spiral-browser/src/agent.rs`); evidence in
`docs/research/2026-12-advisory-tier1-voice.md`. Follow-on
re-gate, if pursued, is a new spike on a future OS/model, not
an amendment to this outcome without fresh measurements.
