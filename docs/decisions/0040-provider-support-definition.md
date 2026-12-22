# ADR 0040 — Provider support is three adapter shapes; the catalogue is metadata, not a support promise

_Renumbered from 0037 on 2026-12-22: two decisions merged under that
number the same day. 0037 is the Linux sandbox applicator._

- **Date:** 2026-12-21
- **Status:** Proposed (owner review)
- **Task:** none (decision record; bounds the claim language
  around M2-18/M2-20)
- **Amends:** nothing in architecture; clarifies the claim
  surface of ADR 0009 (spiral-agent salvage), ADR 0019
  (models.dev catalogue client, M2-20) and Pillar 1
  (`PLAN.md`)
- **Evidence:** `tasks/M2-18-spiral-agent-crate.md`,
  `tasks/M2-20-models-dev-client.md`,
  `docs/research/2026-12-models-dev-client.md`,
  `docs/research/2026-12-differentiator-audit.md` (provider
  adapters item)

## Context

Public wording has drifted ahead of the shipped adapter set:
"support all available models based on the models.dev
catalogue" implies breadth that no task scoped or measured.
What exists today (M2-18, done):

- Anthropic Messages adapter (incl. thinking-block replay)
- OpenAI-compatible chat adapter (any compatible endpoint,
  including Ollama via its OpenAI-compatible surface)
- `LlmProvider` trait + Tier 3 consent-core payload contract
  (ADR 0016)

What M2-20 (done) added is a models.dev **catalogue client**:
provider/model metadata and pricing with ETag caching
(ADR 0019). A model appearing in the catalogue says nothing
about whether Spiral can call it, call it safely within the
egress ledger, or call it well enough to pass the M2-22
harness gates (adaptive ASR, utility, approval counts).

## Decision

1. **Supported means reachable through a shipped adapter
   shape.** The supported set is exactly: Anthropic Messages,
   any OpenAI-compatible endpoint (which includes local
   Ollama), and on-device voices behind the `AdvisoryVoice`
   contract (Tier 1 macOS, Tier 2 component). New shapes are
   added only by spike + harness measurement + an ADR
   amending this one.
2. **The catalogue is discovery and pricing metadata.** It
   may populate pickers and cost estimates (M2-23); a listing
   is never phrased, in docs or UI, as "supported",
   "compatible", or "available in Spiral". Picker entries
   beyond the three shapes, if shown at all, are labelled
   untested until their shape ships.
3. **Claim language.** Site/blog wording says "bring your own
   provider key or local model through three adapter shapes"
   (or equivalent), never "all available models". The §7
   provider picker candidate (`docs/product-feature-map.md`)
   inherits this definition.

## Consequences

- Breadth beyond the three shapes is a feature-map
  candidate (§7), sequenced by measured demand from the
  M3-06 corpus — no task is created by this ADR.
- Provider-specific quirks (auth, streaming, tool-call
  dialects) stay inside their adapter; the grant/approval/
  ledger enforcement in `spiral-agent` is provider-agnostic
  and unchanged.
- If a future shape is spiked and fails its gates, the
  fallback kept is the three-shape set above — recorded
  here so the failure is a no-go, not silent scope growth.

## Wiring

- Tasks: none implements this ADR. Shipped shapes are
  M2-18 (adapters) and M2-20 (catalogue client); breadth
  beyond them stays an unticketed §7 candidate until
  Gate M3 passes or is waived (ADR 0033).
- Gates: PLAN decision-gates bullet (this ADR); new shapes
  need spike + M2-22 harness measurement + ADR amendment
  before any support claim.
