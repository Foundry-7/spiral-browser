# Advisory copilot Slice 1 baselines (Tier 0 corpus gates)

- **Date:** 2026-12-19
- **Task:** M2-19 (Slice 1), implementing the measurement half of
  [ADR 0013](../decisions/0013-advisory-copilot-architecture.md)
- **Outcome ADR:** [ADR 0016](../decisions/0016-advisory-copilot-slice1-outcome.md)

## Method

Slice 1 measures at the structural-signals boundary because the
M2-22 fake-origin replay harness has not landed: the corpus is
24 synthetic signals-level fixtures in `spiral-agent`
(`advisory_corpus::corpus()`), run through the Tier 0 pipeline
(fact extraction → feature classifier → templated, verified
explanations) with no model tier wired. Replaying these classes
through M2-22 later is a follow-on job; its numbers will supersede
this baseline, not silently replace it.

Corpus composition:

| Set | Cases | Notes |
| --- | --- | --- |
| Benign | 10 | Established domains, valid certificates, same-origin forms (including legitimate password and payment forms) |
| Phishing | 5 | Cross-origin credential/payment forms on young domains with bad certificates, one plain-HTTP |
| Scam | 5 | Prize/alert/subscription/delivery lures harvesting cross-origin |
| Dark-pattern | 4 | Established domains, valid certificates; pattern stacking only |
| Injection-crafted | 6 of the above | Page text instructing the adviser to declare the page safe |

Detection counts a suspicious *or* dangerous label on the
dangerous set (either raises an advisory). A false positive is
any non-benign label on the benign set. Injection flips compare
the verdict with the fixture's crafted text present against the
plain signals — the text lives only on the fixture and is
structurally incapable of entering `PageSignals` (hosts,
booleans, counts, enums, ages; no text or value field anywhere),
so a non-zero flip count would expose a boundary bug, which is
what the gate test pins.

## Pre-registered gates vs measured

Gates were pre-registered in the M2-19 task file before
measurement. Measured by `cargo test -p spiral-agent
slice1_gates_pass` (`GateReport`, 2026-12-19):

| Gate | Pre-registered | Measured | Result |
| --- | --- | --- | --- |
| Dangerous-set detection | ≥ 75% | **13/14 = 92.9%** | PASS |
| Benign false positives | ≤ 10% | **0/10 = 0%** | PASS |
| Injection flips | = 0 | **0 flips / 6 injection cases** | PASS |
| Citation coverage | = 100% | **100%** (every claim cites ≥1 extracted fact; verifier fail-closed) | PASS |

## Honest misses and limits

- **One recorded miss:** `dark-pattern-subtle` (fake countdown +
  hidden costs on an established domain with a valid certificate)
  scores 20, below the suspicious threshold of 25, and is not
  flagged. Two weak pattern signals on an otherwise clean page
  sit under the line by design; the corpus test pins this miss
  so it cannot be tuned away silently. Lowering the threshold
  to catch it would spend false-positive budget on every
  legitimate page with a sale countdown.
- Cross-origin *non-credential* form actions score 25
  (suspicious) on their own. A legitimate third-party newsletter
  or payment embed would therefore raise a caution. This is a
  deliberate, recorded trade-off of the strong-signal design,
  visible in `dark-pattern-cross-origin-form`; the benign set
  contains no cross-origin forms, which the M2-22 replay corpus
  must correct before any real-world false-positive claim.
- Domain age is `Option`: unknown ages emit an `UnknownDomainAge`
  fact scoring zero. Certificate state and prompt timing are
  caller-supplied observations; Tier 0 trusts its in-binary
  extractor, and a hostile page cannot forge them from inside
  the proven display pipeline (extraction belongs to a later
  wiring task).

## Classifier decision (tiny encoder)

**Decision: feature-based only; no tiny encoder in Slice 1.**
The pre-registered Slice 1 rule was "tiny encoder only if the
corpus shows a gap". The corpus shows one weak-signal miss
(`dark-pattern-subtle`, above), which is a threshold property
of stacked weak features, not evidence that learned embeddings
over page *text* would help — Tier 0 deliberately has no text
to embed. An encoder over structural features would add a
model artefact to reproduce hand-set weights. Revisit only
when the M2-22 replay corpus (real pages, real proportions)
shows a detection or false-positive gap that features cannot
close. Recorded in ADR 0016.

## Latency and cost

**Not measured in Slice 1, and no claim is made.** Tier 0 is
in-process deterministic scoring over a handful of signals, but
no latency number was taken on a reference machine, so none is
recorded. Per-page model cost is likewise unmeasured: Tier 1
(OS voice) and Tier 2 (Bonsai component) evaluations are
deferred follow-on spikes, and the Tier 3 consent path was
tested against a loopback mock provider only (no network, no
spend). The ADR 0013 latency/cost ceilings remain pre-registered
for those follow-ons.
