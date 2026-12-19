---
id: M2-19
title: Advisory copilot spike — facts/classifier floor, OS-model voice, model component
status: done
branch: task/M2-19
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on:
  - M2-18
  - M2-12
owns:
  - crates/spiral-agent/
  - crates/spiral-browser/
  - docs/research/
  - docs/decisions/
accept:
  - "cargo test -p spiral-agent -p spiral-browser"
  - "cargo deny check"
  - "test -n \"$(find crates/spiral-agent -type f -name '*.rs' 2>/dev/null)\" && test -z \"$(find crates/spiral-agent -type f -name '*.rs' -exec grep -L ADR-0009 {} + 2>/dev/null)\""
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

## Slicing (owner-directed 2026-12-19, before dispatch)

M2-18 has landed (PR #72) and M2-12 long before, so both
dependencies are satisfied. The scope above mixes a shippable
floor with two evaluations that need their own environments
(a Swift FFI shim that only builds on macOS, and a ~0.57 GB
model download driven through llama.cpp). This dispatch
covers **Slice 1**; do not shallow-implement the deferred
evaluations to claim them done.

**Slice 1 (this dispatch): items 1 + 2 + the enforceable core
of 5, plus the data half of 6:**

1. **Tier 0 floor.** Structural page signals as an explicit
   input contract (form actions vs origin, password fields,
   domain age, certificate state, permission-prompt timing,
   dark-pattern flags — *no form values and no free page text
   cross this boundary*), deterministic fact extraction with
   stable fact ids, a feature-based classifier (tiny encoder
   only if the corpus shows a gap — record the decision), and
   templated explanations whose every claim cites fact ids.
   A claim verifier refuses advisories with uncited or
   dangling claims. Ships in-binary, offline.
2. **Corpus + gates first (self-contained).** The M2-22
   fake-origin harness has not landed, so Slice 1's corpus is
   synthetic signals-level fixtures inside `spiral-agent`
   (benign / scam / phishing / dark-pattern sets, plus
   injection-crafted pages whose text tries to flip the
   verdict); M2-22 replay is its own job later. Baselines
   recorded in `docs/research/` BEFORE any model tier:
   detection rate, false-positive rate, citation coverage,
   injection flips. Pre-registered Slice 1 gates: dangerous-
   set detection ≥ 75%, benign false positives ≤ 10%,
   injection flips = 0, citation coverage = 100%. Misses are
   recorded honestly and feed the ADR amendment, not tuned
   away silently.
5-core. **Tier 3 consent path (core).** Facts-only escalation
   payload built from Tier 0 facts (structural exclusion of
   credential/form values by type), gated on an explicit
   per-action consent parameter, sent only through the M2-18
   `ProviderClient` with ledger entries; tested against a
   mock provider, no network in tests.
6-data. **Model-choice data types.** Provenance-labelled
   candidate scores (measured / estimated / vendor-claimed)
   as typed data populated from this spike's corpus results
   and vendor docs; the dashboard UI surface itself is
   deferred (spiral-ui is frozen; surface belongs with the
   shell work).

**Deferred to follow-on spikes ticketed after Slice 1 lands**
(each `depends_on: M2-19`): Tier 1 OS voice (Swift shim +
guided generation + fact-verification of claims, macOS-first)
and Tier 2 Bonsai/llama.cpp evaluation (pinned downloads,
PrismML fork re-verification, licence check). Outcome of
Slice 1 gates recorded as an ADR 0013 amendment (or a short
ADR 0016 spike outcome cross-linking it) either way.

## Result (2026-12-19, Slice 1)

**What changed** (all inside `owns:`):

- `crates/spiral-agent/src/advisory.rs` — Tier 0 input contract
  (`PageSignals`: hosts/booleans/counts/enums/ages only; no form
  values, no free page text, by type) and deterministic fact
  extraction with stable ids (`<kind>:<index>`).
- `crates/spiral-agent/src/advisory_classify.rs` — feature-based
  classifier (documented weights/thresholds, prompt and
  dark-pattern caps), templated explanations citing fact ids,
  fail-closed claim verifier (`verify_advisory` refuses uncited
  and dangling claims), `assess()` composition. Tiny-encoder
  decision recorded: none in Slice 1 (no corpus gap; the single
  miss is a threshold property, not a representation gap).
- `crates/spiral-agent/src/advisory_corpus.rs` — 24-fixture
  synthetic corpus (10 benign / 5 phishing / 5 scam / 4
  dark-pattern, 6 injection-crafted), `evaluate_corpus()` and
  `gate_failures()` for the four pre-registered gates.
- `crates/spiral-agent/src/advisory_escalation.rs` — Tier 3
  consent core: facts-only `EscalationPayload` built from a
  verified `Assessment` by type, per-action `Consent` checked
  before any request is built, sent only through the M2-18
  `ProviderClient` (write-ahead ledger entries included).
- `crates/spiral-agent/src/advisory_models.rs` — model-choice
  data types (6-data): provenance-labelled scores (measured /
  estimated / vendor-claimed with sources); Tier 0 measured
  from this corpus, Bonsai sizes vendor-claimed / Apache-2.0,
  Falcon-E and LFM excluded with reasons.
- `crates/spiral-browser/src/agent.rs` — consumer wiring:
  `AgentRuntime::assess_page`, `advisory_model_choices`,
  `advisory_gate_failures`, `escalate_advisory`.
- `docs/research/2026-12-advisory-baselines.md` — measured
  baselines recorded before any model tier.
- `docs/decisions/0016-advisory-copilot-slice1-outcome.md` —
  ADR 0013 gate-outcome amendment (plus README index entry).

**Measured gates** (24-case corpus, `GateReport`): dangerous-set
detection **13/14 = 92.9%** (gate ≥ 75%, PASS); benign false
positives **0/10 = 0%** (gate ≤ 10%, PASS); injection flips
**0/6** (gate = 0, PASS — text cannot enter `PageSignals`);
citation coverage **100%** (gate = 100%, PASS). One recorded
miss: `dark-pattern-subtle` (two weak patterns, score 20 < 25),
pinned by test so it cannot be tuned away silently. No
latency/cost claim: no model tier was measured in Slice 1.

**Commands run (each as its own call):**

- `bash scripts/doctor.sh` — healthy.
- `cargo fmt --all` then `cargo fmt --all -- --check` — clean.
- `cargo test -p spiral-agent` — 48 passed / 0 failed.
- `cargo test -p spiral-agent slice1_gates_pass -- --nocapture` —
  printed the `GateReport` above.
- `cargo test -p spiral-browser` — all suites passed (37 lib
  tests incl. 3 new advisory tests, plus integration suites).
- `cargo test -p spiral-agent -p spiral-browser` — PASS.
- `cargo deny check` — advisories/bans/licences/sources ok
  (duplicate-crate warnings only, pre-existing).
- `test -n "$(find crates/spiral-agent -type f -name '*.rs'…)" &&
  test -z "$(find … -exec grep -L ADR-0009 …)"` — PASS (every
  `.rs` in spiral-agent carries the ADR-0009 provenance header).
- `just check` — ALL GREEN (fmt, clippy `-D warnings`, workspace
  tests, build, orphan-exports audit incl. spiral-agent 87
  symbols wired, tool-coverage, doc-drift).

**Left open (recorded, not claimed):**

- Tier 1 OS voice (Swift shim + guided generation + fact
  verification) and Tier 2 Bonsai/llama.cpp evaluation are
  deferred follow-on spikes (`depends_on: M2-19`), ticketed by
  the orchestrator after this lands — creating those task files
  is outside this task's `owns:`.
- M2-22 fake-origin replay of this corpus (real proportions,
  legitimate cross-origin forms) owns any real-world
  false-positive claim; the synthetic benign set has none.
- Extractor wiring from the live display pipeline into
  `PageSignals` (cert/domain/prompt observation) is a later
  shell task; `AgentRuntime::assess_page` consumes signals
  at the contract boundary established here.
- Latency/cost ceilings (ADR 0013) unmeasured in Slice 1 by
  design; owned by the deferred tier evaluations.
