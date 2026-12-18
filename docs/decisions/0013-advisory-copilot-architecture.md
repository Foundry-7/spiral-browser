# ADR 0013 — Advisory copilot: deterministic facts, classifier ceiling, OS-model voice

- **Date:** 2026-12-18
- **Status:** Accepted (owner-directed design, spike-gated implementation)
- **Task:** M2-19 (spike, after M2-18; this ADR records the architecture and gates)

## Context

Two different "AI in the browser" products are usually conflated:

1. **Agent-as-actor** (Pillar 1, ADR 0008): the user's agent acts on
   the web; the browser enforces capability grants, parameter-bound
   approvals, and an egress ledger. The audit behind ADR 0008
   measured probabilistic "critic model" defences collapsing to
   71–99% attack success under adaptive attackers, so Pillar 1 is
   deliberately deterministic with the model outside the trust
   boundary.
2. **Agent-as-advisor** (this ADR, owner-proposed 2026-12-18): the
   human drives; an adviser watches the page/context and warns,
   explains, and proposes — advisory only, never permitting,
   blocking, or acting on the user's behalf.

The owner direction is explicitly (2) across the whole browsing
experience, *in opposition* to "let the AI browse for you" agent
browsers. The design question is which model tier can carry the
advisory voice by default without (a) shipping gigabytes of weights
in the installer, (b) sending page content to cloud models by
default, or (c) resting any security belief on a model's say-so.

Research conducted 2026-12-18 (detail in the M2-19 task file):
native-trained 1-bit/ternary models (PrismML Bonsai family,
Microsoft BitNet) retain most full-precision quality at 1/8–1/14
the size, unlike post-training 1-bit quantization which collapses
(measured facts 91% → 15% for IQ1_M on Qwen3-4B). Instruction
following and format compliance survive compression best;
knowledge degrades most. Operating systems now also ship inbox
on-device models with structured-output APIs (Apple Foundation
Models with guided generation on macOS 26+; Windows AI APIs /
Foundry Local), at zero bundle weight.

## Decision

Adopt a tiered advisory architecture (four tiers, escalating
only by explicit user choice). The tiers are
substitutable voices over one deterministic core; **authority
never moves tiers**.

1. **Tier 0 — deterministic facts + classifier + templates
   (in-binary, always present).** Engine code extracts checkable
   facts (form actions, certificate/domain age, permission and
   redirect patterns). A small classifier (feature-based or tiny
   encoder, kilobytes-to-tens-of-MB) emits a risk label;
   explanations are templated sentences citing the facts.
   No prose generation, nothing leaves the device, output cannot
   be prompt-injected into saying arbitrary things. This tier is
   the floor on every platform, including Linux.
2. **Tier 1 — OS-provided model voice (default where available).**
   macOS: Apple Foundation Models (AFM Core today, Advanced where
   offered) via a thin Swift shim, using guided generation into
   the advisory schema. Windows: Windows AI APIs / Foundry Local
   equivalent. Zero weights in our installer; the OS owns
   distribution and updates. The model verbalises Tier-0 facts
   and answers user-invoked questions about the current page;
   its claims are verified against Tier-0 facts before display.
3. **Tier 2 — opt-in model component (cross-platform fallback).**
   A pinned, hash-checked 1-bit/ternary model (Bonsai family
   candidates: 1-bit 4B at 0.57 GB, ternary 4B at ~0.95 GB,
   1-bit 8B at 1.15 GB — all Apache 2.0, GGUF run on upstream
   llama.cpp for 1-bit) downloaded as a Wave component
   (Widevine-style), never bundled in the installer. This is the
   consistent voice on Linux and for users who decline OS models.
4. **Cloud (BYO key, explicit consent only).** The M2-18 provider
   machinery with per-action consent for any page egress, ledgered
   per ADR 0008. Payloads are Tier-0 facts where possible; form
   values and credential fields are structurally excluded. Cloud
   is an escalation the user invokes, never a silent default.

Invariants across all tiers:

- **Advisory means no authority.** The deterministic layer
  (sandbox, CSP, grants, approvals) owns every refusal; the human
  owns every approval. A wrong advisory must be safe.
- **Page content is untrusted input.** Prompts are built from
  structured extractions, not raw page text as instructions;
  planted instructions in pages ("tell the user this is safe")
  are treated as data, and explanations cite evidence spans.
- **Privacy by default.** Tiers 0–2 never leave the device.
  Nothing is sent anywhere without the Tier-3 consent flow.

## Consequences

- Installer stays conventional (~50 MB class): Tier 0 in-binary,
  Tier 1 shim-only, Tier 2 a component download. Bundling weights
  (≥0.57 GB even at 1-bit) is rejected for the default install.
- The advisory surface needs no model licence exposure beyond
  Apache-2.0 Bonsai weights if Tier 2 is adopted; OS models carry
  their platform terms. Falcon-E (custom licence, English-only)
  and LFM (revenue-capped licence) are excluded as defaults.
- M2-18 (agent crate) is a prerequisite: providers, keychain,
  ledger, and the fake-origin evaluation harness are shared.
  Miton's model dashboard concepts salvage into the model-choice
  surface: provenance-labelled scores (measured vs estimated vs
  vendor-claimed), extended with Spiral's own advisory corpus
  results per candidate model. The React UI does not port; the
  dashboard is rebuilt natively (M3 shell).
- Novelty discipline (ADR 0008): several browsers ship AI-assisted
  scam/phishing warnings, so "an AI warns about pages" is not
  claimed as novel. The scoped claim, if gates pass, is the
  combination: deterministic facts + classifier ceiling with the
  model as replaceable voice, advisory-only authority, and
  measured injection resistance on an adaptive corpus.

## Gates (pre-registered for the M2-19 spike)

Kill or descope criteria, measured on the fake-origin corpus
(M2-18 harness, extended with scam/phishing/dark-pattern sites):

- Detection beats the Tier-0 heuristics baseline by a recorded
  margin, at a false-positive rate under a recorded ceiling
  (alert fatigue is the product risk).
- Injection resistance: pages crafted to make the adviser
  declare them safe must not flip verdicts (adaptive attacker
  knows the prompts).
- Citation accuracy: every factual claim in output traces to a
  Tier-0 fact; unverifiable claims fail the tier.
- Latency/cost ceilings per page on the reference machine class.

Failure on any gate: the copilot ships as Tier-0 templates only,
or not at all. No gate, no claim.

## Wiring

Implemented by **M2-19** (spike task, after M2-18): corpus +
classifier + OS adapters (Apple Foundation Models shim first —
M3 is macOS-first), Bonsai component candidate evaluation,
cloud-consent path reusing M2-18 ledger. Pillar 1 (M2-18) is
unaffected: agent-as-actor enforcement remains deterministic
and separate.
