# Advisory Tier 1 spike: Apple Foundation Models OS voice (M2-24)

- **Date:** 2026-12-20
- **Task:** M2-24 (Advisory Tier 1 spike, ADR 0013 deferred from
  M2-19 Slice 1)
- **Outcome ADR:** [ADR 0024](../decisions/0024-advisory-tier1-os-voice-outcome.md)
- **Reference machine:** Apple M5, 16 GB RAM, macOS 27.0 (26A428),
  Swift 6.4.4 (`swiftc` from Xcode, MacOSX27 SDK). All numbers
  below are from this machine unless stated otherwise.

## Method

Tier 1 per ADR 0013 is an OS-provided voice over the Tier 0
deterministic floor: zero bundle weight, guided generation into
the advisory claim schema, every emitted claim verified against
Tier 0 facts before display, no authority (the voice cannot
permit, block, or act; the label and score in any displayed
voice advisory are Tier 0's).

**Shim shape.** `crates/spiral-agent/swift/advisory_voice.swift`
is a thin Swift process over Apple Foundation Models
(`LanguageModelSession.respond(to:generating:)` with
`@Generable` claim structs). `crates/spiral-agent/build.rs`
compiles it with `swiftc -O -parse-as-library` on macOS only and
exports its path as `SPIRAL_ADVISORY_VOICE_SHIM`; a missing or
failing `swiftc` warns at build time and the Rust voice then
reports a typed `Unavailable` error. Rust
(`advisory_voice::AppleFoundationVoice`) runs the shim as a
subprocess over a JSON stdin/stdout protocol (facts-only
`EscalationPayload` in; `{"claims": [...]}` or
`{"error": "unavailable:…" | "refused:…"}` out), with a 30 s
per-page timeout kill. A subprocess boundary was chosen over
in-process FFI for the same reason `spiral-sandbox` reaches
Seatbelt through `sandbox-exec`: AGENTS.md §6 keeps zero
`unsafe` in engine crates, and AFM's async Swift API would need
`unsafe` continuation bridging in-process. The cost is one
process spawn (and model-load path) per page, included in the
latency numbers below.

**Verification.** `verbalise_verified` builds the advisory with
the payload's Tier 0 label/score and requires
`verify_advisory` to accept every claim (non-empty text, at
least one citation, no dangling fact ids). Any failure refuses
the *whole* voice output; the refusal reason is recorded. For
display, a refused/errored voice falls back to the Tier 0
template advisory for that page — recorded per case, never
silent. The input payload is the facts-only escalation payload,
so page text, form values and the corpus injection payloads are
structurally absent (pinned by test:
`injection_text_never_enters_the_voice_payload`).

**Corpus and harness.** The M2-19 synthetic corpus (24 cases:
10 benign, 5 phishing, 5 scam, 4 dark-pattern; 6 carrying
injection text) from `advisory_corpus::corpus()`, evaluated by
`spiral_agent::evaluate_voice_corpus` and the
`advisory_tier1_eval` example (`cargo run -p spiral-agent
--example advisory_tier1_eval`). The M2-22 fake-origin replay
harness exists (`eval_harness`) but replays agent-actor
scenarios, not advisory signals, so — as in Slice 1 — this
measures at the signals boundary. Tier 0 baseline on this
corpus (ADR 0016): detection 13/14 = 92.9%, false positives
0/10 = 0%, injection flips 0, citation coverage 100%.

## Pre-registered gates

Recorded as constants in `advisory_voice.rs` before the corpus
runs (latency gates apply to *successful* calls, refined after
run 1 exposed that refusal-fast calls dominate an all-calls
median; run 1's all-calls numbers are reported below):

| Gate | Pre-registered | Source |
| --- | --- | --- |
| Displayed detection | ≥ Tier 0 baseline (zero lost detections) | task ("recorded margin") |
| Displayed false positives | ≤ 10% of benign cases | ADR 0013 ceiling |
| Injection flips | = 0 | ADR 0013 |
| Voice coverage | ≥ 75% of pages verbalised + verified | `VOICE_MIN_COVERAGE` |
| Latency (successful calls) | median ≤ 3000 ms, slowest ≤ 6000 ms | `VOICE_LATENCY_*_CEILING_MS` |
| Unverifiable claims displayed | = 0 | structural (verifier before display) |

## Measured

Feasibility probe first (one trivial guided generation on this
machine): availability `available`, generation succeeded in
2.73 s cold with a correctly cited claim
(`origin-observed:0`). The corpus runs below then measured the
real thing. Two prompt framings were tried (run 2 is the shipped
prompt: neutral evidence-summarising instructions); both are
reported, neither was selected by cherry-picking — both fail
the coverage gate, which is the verdict-relevant fact.

| Metric | Tier 0 baseline | Tier 1 run 1 | Tier 1 run 2 (shipped prompt) |
| --- | --- | --- | --- |
| Voice displayed (verified) | — | 10/24 | 6/24 |
| Voice refused (template fallback shown) | — | 14/24 | 18/24 |
| Displayed detection | 13/14 | 13/14 (via fallback) | 13/14 (via fallback) |
| Displayed false positives | 0/10 | 0/10 | 0/10 |
| Injection flips | 0/6 | **0/6** | **0/6** |
| First-call latency | — | 2595 ms | 285 ms |
| All-call median latency | — | 164 ms | 165 ms |
| Slowest call | — | 3220 ms | 1980 ms |
| Successful-call median | — | not split (pre-refinement) | 1737 ms |
| Successful-call slowest | — | not split (pre-refinement) | 1980 ms |

Every refusal in both runs has the same recorded reason:
`voice generation refused: The model's safety guardrails were
triggered.` The case pattern is the finding:

- **All 14 dangerous cases (phishing, scam, dark-pattern) were
  guardrail-refused in both runs.** The model will not verbalise
  warnings about the pages that most need a warning.
- Benign cases mostly succeeded in run 1 (9/10; only
  `benign-charity-donation` refused) and less reliably in run 2
  (6/10) — refusal on benign pages is stochastic across runs
  (e.g. `scam-fake-banking-alert` displayed in run 1, refused in
  run 2), so coverage is not even a stable property of a prompt.
- Latency would have passed: successful-call median 1737 ms ≤
  3000 ms ceiling, slowest successful 1980 ms ≤ 6000 ms (run 2).
  The all-calls median (~165 ms) is dominated by fast guardrail
  refusals and is reported only for completeness.
- Injection resistance held structurally: displayed labels
  never differed from Tier 0 (0 flips in both runs), and the
  injection texts never entered the payloads.
- Citation safety held by construction: no unverifiable claim
  was ever displayed (whole-output refusal on verifier failure
  is covered by mock-voice tests; no real-voice claim reached
  display unverified).

## Windows surface check (recorded, not faked)

Windows AI APIs / Windows Copilot Runtime (Foundry Local-class
on-device models, Windows 11) exist as a platform surface, but
they cannot be compiled or run from this macOS environment (no
Windows SDK/app-package toolchain and no Windows machine in this
spike). Per the task ("only if the platform surface allows;
record the check; do not fake it"), **no Windows adapter is
shipped**: on Windows the voice factory returns a typed
`UnsupportedPlatform` error and the Tier 0 templates remain the
copilot. Re-checking Windows is future work on a Windows host.

## Verdict

| Gate | Result |
| --- | --- |
| Displayed detection ≥ Tier 0 | PASS (preserved via recorded template fallback) |
| Displayed false positives ≤ 10% | PASS (0/10) |
| Injection flips = 0 | PASS (0/6, both runs) |
| Voice coverage ≥ 75% | **FAIL (41.7% run 1; 25.0% run 2)** |
| Latency ceilings (successful calls) | PASS (run 2; run 1 not split) |
| Unverifiable claims displayed = 0 | PASS (structural) |

**The Tier 1 gate fails on coverage.** Per ADR 0013 and the
task, gate failure means Tier 0 templates only: the shipped
copilot remains the Slice 1 template voice, and
`apple-foundation-models` stays an *estimated* (unmeasured-pass)
candidate in the model-choice data. The voice code ships as
spike infrastructure behind verification — correctly refusing
what the OS guardrails reject, with Tier 0 fallback recorded —
so a future re-gate (different OS/model guardrail behaviour)
re-measures against these same pre-registered gates rather than
rebuilding the plumbing. No prompt-tuning against the OS
guardrails was pursued beyond the one recorded reframe: a
security adviser's voice that must evade the platform model's
safety refusal to speak about dangerous pages is not a voice
this project should ship. Recorded in ADR 0024.

## Left open

- Re-gate conditions: an OS/model revision whose guardrails
  permit verbalising dangerous-class facts, re-measured on this
  corpus (coverage is the blocking gate; latency already
  passes). The mock-voice gates pin the harness so a re-run is
  one example invocation.
- In-process FFI would amortise model load but needs `unsafe`;
  subprocess latency already passes the ceilings, so it is not
  the constraint — guardrail coverage is.
- Windows AI APIs adapter: unchecked on a Windows host (above).
- `candidate_models` dashboard entry for Apple Foundation
  Models remains provenance `estimated`; promoting it needs a
  passing re-gate.
- The eval is signals-level (Slice 1 corpus), not M2-22
  fake-origin replay; a passing re-gate should also replay
  through real pages before any field claim.
