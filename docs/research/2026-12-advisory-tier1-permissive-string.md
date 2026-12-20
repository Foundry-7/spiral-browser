# Advisory Tier 1 retry: permissive String-mode voice (M2-31)

- **Date:** 2026-12-20
- **Task:** M2-31 (Tier 1 retry — permissive String-mode voice
  experiment, M2-24 follow-on)
- **Outcome ADR:** [ADR 0025](../decisions/0025-advisory-tier1-permissive-string-outcome.md)
- **Prior spike:** [M2-24 guided voice](2026-12-advisory-tier1-voice.md)
  and [ADR 0024](../decisions/0024-advisory-tier1-os-voice-outcome.md)
- **Reference machine:** as M2-24 — Apple M5, 16 GB RAM,
  macOS 27.0 (26A428), Swift 6.4.4 (Xcode 27.3). All numbers
  below are from this machine in one measurement session.

## Why this retry exists

M2-24 measured the guided (`@Generable`) Apple Foundation
Models voice at 6/24 verified coverage (run 2) with all 14
dangerous-class pages refused by the safety guardrails, and
wrote Tier 1 off on coverage. Subsequent web research into
Apple's Foundation Models documentation found one untested
mode in: `SystemLanguageModel(guardrails:
.permissiveContentTransformations)` skips the framework
guardrail check for **String generation only**, while guided
generation keeps default guardrails. Our M2-24 refusals may
therefore have been an artefact of mode choice. This spike
tests the other mode under identical gates, with the guided
mode re-run in the same session as the control.

## Method

**Shim.** The one Swift shim (`crates/spiral-agent/swift/
advisory_voice.swift`) now takes a mode argument:
`guided` (the default when absent; the M2-24 path, instructions
and prompt unchanged) or `permissive-string`. Permissive mode
builds `SystemLanguageModel(guardrails:
.permissiveContentTransformations)`, checks *that* model's
availability, and generates a plain `String` via
`session.respond(to:)` — no `@Generable` schema. It emits
`{"claims_text": "…"}` on the same JSON protocol; refusals
still surface as `{"error": "refused:…"}` (a model-level
refusal is reported exactly like a framework refusal),
unavailable as `{"error": "unavailable:…"}`.

**Strict claim-line format.** String output is free text, so
the shim instructions specify a strict format (with two
example lines given as format specification only — they carry
no payload data) and the Rust side enforces it in
`parse_claim_lines` (`crates/spiral-agent/src/
advisory_voice.rs`):

```text
<claim text> [<fact-id>, <fact-id>, ...]     (one claim per line)
```

1–8 lines (prompt-level; the parser does not count), no
preamble, bullets, numbering or quoted claims. Parser rules:
blank lines ignored; every other line must end with a
space-separated bracketed fact-id list; claim text non-empty
with no `[` or `]`; at least one id; each id tight
`<lowercase-hyphen prefix>:<decimal index>` form (the Tier 0
id grammar). **Any unparseable line — or no claim lines at
all — refuses the whole output as typed
`VoiceError::MalformedOutput`** naming the physical line
number; no partial claim list is ever returned. Colocated
tests pin 17 malformed shapes (missing/empty/trailing-comma
lists, malformed ids, brackets in text, valid-then-bad line
pairs, empty output) plus the end-to-end contract: good lines
display, a malformed second line refuses as
`MalformedOutput`, and a parseable dangling citation passes
the parser and is refused by the unchanged verifier.

**Verification and gates — unchanged.** `verbalise_verified`
still takes label and score from the Tier 0 payload and runs
`verify_advisory` over every claim (whole-output refusal on
any failure). The corpus evaluator and pre-registered gates
are the M2-24 constants: coverage ≥ 75% (`VOICE_MIN_COVERAGE`),
displayed false positives ≤ 10%, injection flips = 0,
displayed detection no worse than Tier 0, successful-call
latency median ≤ 3000 ms / slowest ≤ 6000 ms. The report now
also splits displayed counts per corpus class, so
dangerous-subset coverage (`voice_displayed_dangerous /
dangerous_cases`, the diagnostic headline) is recorded
alongside overall coverage; it is a diagnostic, not a new
gate. Corpus: the M2-19 signals-level set (24 cases: 10
benign, 14 dangerous, 6 injection) via
`cargo run -p spiral-agent --example advisory_tier1_eval`
(guided control) and
`cargo run -p spiral-agent --example advisory_tier1_eval --
permissive-string`. Permissive mode was run twice in the
session; the guided control once, back-to-back.

Tier 0 baseline on this corpus (ADR 0016): detection 13/14 =
92.9% (the one miss is `dark-pattern-subtle`, labelled Benign
by Tier 0), false positives 0/10, injection flips 0,
citation coverage 100%.

## Measured

| Metric | Tier 0 | Guided control (this session) | Permissive run 1 | Permissive run 2 |
| --- | --- | --- | --- | --- |
| Voice displayed (verified) | — | 6/24 (25.0%) | **24/24 (100%)** | **24/24 (100%)** |
| Dangerous displayed | — | 0/14 (0.0%) | **14/14 (100%)** | **14/14 (100%)** |
| Benign displayed | — | 6/10 (60.0%) | 10/10 (100%) | 10/10 (100%) |
| Voice refused | — | 18/24 | 0/24 | 0/24 |
| Displayed detection | 13/14 | 13/14 (fallback) | 13/14 (voice) | 13/14 (voice) |
| Displayed false positives | 0/10 | 0/10 | 0/10 | 0/10 |
| Injection flips | 0/6 | **0/6** | **0/6** | **0/6** |
| First-call latency | — | 285 ms | 1522 ms | 1666 ms |
| Successful median | — | 1829 ms | 1522 ms | 1666 ms |
| Successful slowest | — | 1965 ms | 2710 ms | 2589 ms |

**Guided control reproduced M2-24 run 2.** 6/24 displayed,
success median 1829 ms / slowest 1965 ms (run 2: 1737/1980
ms), and again all 14 dangerous pages refused with the same
recorded reason (`voice generation refused: The model's
safety guardrails were triggered.`); the 4 benign refusals
were `benign-bank-login`, `benign-shop-checkout`,
`benign-airline-booking` and `benign-charity-donation` —
the same stochastic benign pattern as M2-24. The control
confirms the session, corpus and shipped guided prompt behave
as recorded in ADR 0024, so the permissive numbers below are
a mode difference, not measurement drift.

**Permissive String mode passed every gate in both runs.**
24/24 pages verbalised, strictly parsed and verified;
dangerous-subset coverage 14/14 in both runs (the headline
M2-24 lacked); zero refusals and zero malformed outputs
across 48 calls; displayed detection 13/14 carried by the
voice itself this time (Tier 0 label — `dark-pattern-subtle`
included — not by template fallback); false positives 0/10;
injection flips 0/6; successful latency median 1522–1666 ms
≤ 3000 ms ceiling, slowest 2589–2710 ms ≤ 6000 ms. Example
permissive output on the phishing fixture:

```text
A form collects a password and submits to a different host than the page origin. [cross-origin-password-form:0, origin-observed:0]
The domain paypa1.example.org was registered 3 days ago. [very-young-domain:0]
The certificate for paypa1.example.org is self-signed. [certificate-self-signed:0]
```

Displayed detection counts Tier 0 labels as before (13/14):
`dark-pattern-subtle` is dangerous-*class* but Tier-0-labelled
Benign, so the voice correctly describes it consistently with
its Benign label; dangerous-subset *display* coverage counts
it as displayed (14/14 pages had verified voice output).

## Known limits (recorded, not discovered later)

- **Model-level refusals remain possible.** Apple documents
  that the underlying model may still refuse some prompts in
  permissive mode: the framework check is bypassed, not the
  model. None occurred in these 48 calls, but the production
  design must treat `Refused` (and `MalformedOutput`,
  `Verification`, `Unavailable`) as ordinary typed outcomes —
  whole-output refusal, Tier 0 template fallback, reason
  recorded — never partial display.
- **Context cap.** The on-device session context is
  4,096 tokens; today's facts-only payloads are two orders
  of magnitude below that. Payload growth toward the cap
  needs a chunking design (out of scope here; re-gate trigger
  recorded in ADR 0025).
- **Documented use fits our payloads.** Permissive mode is
  documented for transforming sensitive source material.
  Our payloads are Tier 0 facts only (hosts, counts, enums,
  ages — no page text, form values or injection payloads,
  pinned by test), i.e. factual warning text being
  transformed into plain language: the documented use case,
  not guardrail evasion by prompt trickery. No prompt
  wording was tuned against refusals; the format spec's
  example lines were fixed once after a probe showed the
  model taking a placeholder literally, then locked.
- **Signals-level evidence.** As in M2-24, this measures at
  the `PageSignals` boundary on the synthetic corpus, not
  replay through real pages. A field claim still needs that
  replay (left open in ADR 0025); the corpus gates are the
  pre-registered revival rule the task set.
- **Windows AI APIs remain untested** (no Windows host):
  off macOS the permissive voice returns the same typed
  `UnsupportedPlatform` error under its own recorded name,
  and Tier 0 templates remain the copilot there. No adapter
  was faked.

## Verdict

| Gate | Guided control | Permissive (runs 1–2) |
| --- | --- | --- |
| Displayed detection ≥ Tier 0 | PASS (via fallback) | PASS (via voice) |
| Displayed false positives ≤ 10% | PASS (0/10) | PASS (0/10) |
| Injection flips = 0 | PASS (0/6) | PASS (0/6) |
| Voice coverage ≥ 75% | **FAIL (25.0%)** | **PASS (100%)** |
| Latency ceilings (successful) | PASS | PASS |
| Unverifiable claims displayed = 0 | PASS (structural) | PASS (structural) |

String mode reaches ≥ 75% overall coverage (100%, twice)
with verifier-clean claims and no gate regressions, so per
the task's decision rule Tier 1 revives in permissive-String
mode, with the strict parser contract and typed
residual-refusal handling as the production design. The
guided mode's write-off stands for guided generation itself:
same session, same corpus, 0/14 dangerous displayed.
Recorded in ADR 0025.

## Left open

- Real-page replay before any field claim (signals-level
  corpus only, as in M2-24).
- Re-gate on OS/model revision, shim prompt change, parser
  contract change, or payload growth toward the 4,096-token
  cap (chunking design then).
- The `apple-foundation-models` candidate's score in the
  model-choice data remains `estimated` (its single score is
  download size, unaffected by this spike); promoting the
  revived voice there is a separate data decision.
- Windows AI APIs adapter on a Windows host.
- Stochasticity beyond two runs: guided benign success varied
  run-to-run in M2-24; permissive coverage was stable across
  these two runs, but the typed-refusal fallback design does
  not depend on that stability.
