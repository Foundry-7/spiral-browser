---
id: M2-19
title: Advisory copilot spike — facts/classifier floor, OS-model voice, model component
status: todo
branch:
agent:
depends_on:
  - M2-18
  - M2-12
owns:
  - crates/spiral-agent/
  - crates/spiral-browser/
accept:
  - "cargo test -p spiral-agent -p spiral-browser"
  - "just check"
---

# M2-19 — Advisory copilot spike (ADR 0013)

Owner-directed spike implementing ADR 0013's three tiers behind
measured gates. Advisory only: the human drives, deterministic
enforcement (sandbox/CSP/grants) keeps all authority, and no tier
may permit, block, or act. Sequencing: after M2-18 lands the
provider/keychain/ledger/harness machinery this spike reuses;
M2-12 text/i18n is a dependency for multilingual explanation
quality checks.

Scope, in order:

1. **Tier 0 floor:** deterministic page-fact extraction (form
   actions, certificate/domain age, permission patterns) + small
   classifier (feature-based first; tiny encoder only if the
   corpus shows a gap) + templated explanations citing facts.
   Ships in-binary, works everywhere offline.
2. **Corpus + gates first:** extend the M2-18 fake-origin harness
   with scam/phishing/dark-pattern sites; record baseline
   (Tier-0 only) detection, false-positive rate, citation
   accuracy, and injection resistance (pages crafted to flip the
   adviser's verdict) *before* any model tier is wired.
3. **Tier 1 OS voice:** Apple Foundation Models adapter (Swift
   shim + guided generation into the advisory schema) as the
   macOS-first default; Windows AI APIs adapter if the platform
   allows. Claims verified against Tier-0 facts before display.
4. **Tier 2 component candidate:** evaluate pinned 1-bit/ternary
   Bonsai downloads (1-bit 4B 0.57 GB, ternary 4B ~0.95 GB,
   1-bit 8B 1.15 GB; Apache 2.0) through llama.cpp behind the
   M2-18 provider trait; component-download only, never bundled.
5. **Tier 3 cloud consent path:** BYO-key escalation with
   per-action consent + ledger entries (ADR 0008), facts-only
   payloads, credential/form values structurally excluded.
6. **Model choice surface:** Miton dashboard salvage (ADR 0009
   clean-room concepts): provenance-labelled scores (measured /
   estimated / vendor-claimed) plus this spike's corpus results
   per candidate model, latency and cost per page.

Gates (ADR 0013, pre-registered): beat the Tier-0 heuristics
baseline by a recorded margin at a recorded false-positive
ceiling; injection corpus must not flip verdicts; every factual
claim cites a Tier-0 fact; latency/cost ceilings on the
reference machine. Any gate failure → Tier-0 templates only, or
no copilot; the outcome is recorded as an ADR 0013 amendment.

Research notes (2026-12-18): native-trained 1-bit/ternary models
(Bonsai family, BitNet) avoid the post-training quantization
cliff (IQ1_M facts collapse 91% → 15% measured); instruction
following survives compression best, knowledge degrades most —
which fits the facts-first design (deterministic extraction
carries knowledge, the model verbalises). 1-bit GGUF runs on
upstream llama.cpp; ternary Q2_0 needed PrismML's fork at last
check — re-verify at spike time. Falcon-E (custom licence,
English-only) and LFM (revenue-capped licence) are excluded as
defaults.
