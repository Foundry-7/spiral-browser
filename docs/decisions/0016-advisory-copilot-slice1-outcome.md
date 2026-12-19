# ADR 0016 — Advisory copilot Slice 1 outcome (Tier 0 floor ships, model tiers deferred)

- **Date:** 2026-12-19
- **Status:** Accepted (spike outcome; amends ADR 0013's gate record)
- **Task:** M2-19 Slice 1; follow-ons deferred below
- **Amends:** [ADR 0013](0013-advisory-copilot-architecture.md) (gate outcomes only; architecture unchanged)

## Context

ADR 0013 (2026-12-18) pre-registered gates for the advisory
copilot spike: beat the Tier 0 heuristics baseline by a recorded
margin at a recorded false-positive ceiling, resist injection,
cite facts for every claim, and meet latency/cost ceilings. The
M2-19 task sliced the work: Slice 1 ships the Tier 0 floor, the
self-contained corpus and gates, the Tier 3 consent core and the
model-choice data types; Tier 1 (OS voice) and Tier 2 (Bonsai
component evaluation) need their own environments and are
deferred to follow-on spikes ticketed after Slice 1 lands (each
`depends_on: M2-19`; creating those task files is orchestrator
work outside M2-19's `owns:`).

## Decision

1. **Tier 0 floor ships as measured.** Deterministic extraction
   from a structural input contract (`PageSignals`: hosts,
   booleans, counts, enums, ages — no form values, no free page
   text, by type), stable fact ids, a feature-based classifier,
   templated explanations citing fact ids, and a fail-closed
   claim verifier. All four pre-registered Slice 1 gates pass on
   the synthetic corpus: dangerous-set detection **13/14 =
   92.9%** (gate ≥ 75%), benign false positives **0/10 = 0%**
   (gate ≤ 10%), injection flips **0/6** (gate = 0), citation
   coverage **100%** (gate = 100%). Full method, the one
   recorded weak-signal miss, and the limits of a signals-level
   corpus: `docs/research/2026-12-advisory-baselines.md`.
2. **No tiny encoder.** The Slice 1 corpus shows no gap that
   justifies one: the single miss is two stacked weak dark
   patterns under the suspicious threshold on an otherwise
   clean page — a threshold property, not a representation
   gap, and Tier 0 has no page text to embed by design.
   Revisit only on M2-22 replay evidence.
3. **Tier 3 consent core ships.** Facts-only escalation payloads
   (structural exclusion of credential/form values by type),
   explicit per-action consent checked before any request is
   built, sent only through the M2-18 `ProviderClient` with
   write-ahead ledger entries. Tested against a loopback mock
   provider; no network, no spend.
4. **Model tiers deferred, data types ship.** Tier 1 (Apple
   Foundation Models Swift shim, macOS-first) and Tier 2
   (pinned Bonsai downloads through llama.cpp, PrismML fork
   re-verification, licence check) become follow-on spikes.
   The model-choice surface ships as provenance-labelled data
   (`measured` / `estimated` / `vendor-claimed` with sources);
   Tier 0 scores are measured from this corpus, Bonsai sizes
   are vendor-claimed from the M2-19 research notes, and
   Falcon-E / LFM remain excluded as defaults per ADR 0013.
   No latency or per-page cost claim is made for any model
   tier: none was measured in Slice 1.

## Consequences

- ADR 0013's gates stand as pre-registered; Slice 1 amends only
  their outcome column. The Tier 0 template floor is the
  shipped copilot until a follow-on tier *beats* these baselines
  at the recorded false-positive ceiling on the M2-22 replay
  corpus — a model voice that cannot beat 92.9% / 0% here does
  not replace the templates.
- Advisory authority is unchanged: Tier 0 and the consent core
  may warn and explain; sandbox/CSP/grants keep every refusal,
  and the human keeps every approval.
- The synthetic corpus is a floor, not a field trial: its
  benign set has no legitimate cross-origin forms, so no
  real-world false-positive claim follows from the 0% above.
  M2-22 replay owns that correction.

## Wiring

Implemented by **M2-19 Slice 1** (`crates/spiral-agent/src/
advisory*.rs`, consumed by `crates/spiral-browser/src/agent.rs`).
Follow-on spikes (Tier 1 OS voice; Tier 2 Bonsai/llama.cpp
evaluation), each `depends_on: M2-19`, are ticketed by the
orchestrator after Slice 1 lands; M2-22 fake-origin replay of
this corpus is its own later job.
