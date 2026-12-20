# ADR 0026 — Advisory Tier 2 component voice passes its gates (1-bit 4B recommended; upstream-only pins)

- **Date:** 2026-12-20
- **Status:** Accepted (spike outcome; amends ADR 0013's Tier 2
  gate record)
- **Task:** M2-25 (Advisory Tier 2 spike — Bonsai 1-bit/ternary
  component evaluation, deferred from M2-19)
- **Amends:** [ADR 0013](0013-advisory-copilot-architecture.md) (Tier 2 outcome only; tier architecture unchanged), following [ADR 0016](0016-advisory-copilot-slice1-outcome.md), [ADR 0024](0024-advisory-tier1-os-voice-outcome.md) and [ADR 0025](0025-advisory-tier1-permissive-string-outcome.md)
- **Evidence:** `docs/research/2026-12-advisory-tier2-bonsai.md`

## Context

ADR 0013 pre-registered that a model voice may replace the
Tier 0 templates only by beating the measured baseline at the
recorded false-positive ceiling, without injection flips, with
every claim cited, inside latency ceilings. ADR 0016 shipped
the Tier 0 floor and deferred Tier 2 (pinned 1-bit/ternary
Bonsai downloads through llama.cpp, component-download only)
to this spike. ADR 0025 revived Tier 1 in permissive String
mode as the macOS default voice; Tier 2 remains the
cross-platform fallback candidate for platforms and users
without an OS voice. M2-25 re-verified upstream status at
spike time, pinned three Apache-2.0 component files by
revision, size and SHA-256, built the component voice behind
the Tier 1 `AdvisoryVoice` contract (plus a `LlamaCppProvider`
behind the M2-18 `LlmProvider` trait for llama-server), and
measured all three candidates on the M2-19 corpus on the
reference machine (Apple M5, 16 GB, macOS 27.0, upstream
llama.cpp b13368, Metal).

## Decision

1. **Tier 2 gate passes; the 1-bit 4B is the recommended
   component.** Measured verified coverage and gates (same
   pre-registered constants as Tier 1): Bonsai 1-bit 4B
   displayed **24/24 pages in both runs** (dangerous 14/14,
   benign 10/10), displayed detection 13/14, false positives
   0/10, injection flips 0/6, successful latency median
   1443–1844 ms / slowest 2140–3014 ms against the 3000/6000 ms
   ceilings — every gate passes, zero unverifiable claims
   displayed. Bonsai 1-bit 8B also displays 24/24 with every
   gate passing (median 2572 ms) at twice the download and
   slower latency, so it is dominated by the 4B here. Ternary
   Bonsai 4B in the official group-64 `Q2_0` encoding passes
   the pre-registered gates at 19/24 coverage (79.2%, floor
   75%) with template fallback on 5 refusals — three dangling
   citations copied from the prompt's format example and two
   invented fact ids, all refused before display. The shipped
   recommendation is therefore the pinned 1-bit 4B component
   (0.57 GB download), with the other two recorded as measured
   alternatives.
2. **Upstream-only pinning; the PrismML fork is not a
   dependency.** All three pinned files run on upstream
   llama.cpp as re-verified and measured (`Q1_0` merged
   upstream; official group-64 `Q2_0` merged upstream). The
   legacy group-128 ternary file is deprecated and fork-only:
   measured on this machine, the installed upstream build
   refuses to load it (exit 1). Pinning it — or the fork-only
   `PQ2_0` packing — would cost a third-party fork binary
   supply chain for a ~6% smaller download. Rejected; the
   fork path can be revisited only with its own supply-chain
   review. Licence re-verification: all pinned repositories
   are Apache-2.0 at their pinned revisions; Falcon-E and LFM
   remain excluded as defaults. The Bonsai 2 generation was
   not evaluated (different model generation from the
   task-pinned files) and no claim is made for it.
3. **Tier 2 is opt-in; Tier 1 remains the macOS default.**
   The component is downloaded explicitly, digest-verified at
   open (size and SHA-256 against the pin; unpinned bytes are
   refused), and never bundled in the installer. Where the
   component or binary is absent, callers get a typed error
   and display the Tier 0 template advisory (or the Tier 1
   voice where present) with the reason recorded — no silent
   tier substitution. The runtime default OS voice is
   unchanged (ADR 0025); `AgentRuntime::component_voice` /
   `verbalise_assessment_component` expose Tier 2 for
   platforms and users without an OS voice.
4. **Production design: same contract as Tier 1.** Subprocess
   boundary to upstream `llama-completion` (clean stdout;
   zero `unsafe`), the Tier 1 permissive claim-line format and
   strict parser, `verify_advisory` over every claim before
   display, label and score always Tier 0's. The only
   transport adaptation is stripping two content-free framing
   artefacts (the tool's trailing end-of-text marker and a
   leading empty think block); non-empty model reasoning text
   still refuses whole-output. Greedy sampling (`--temp 0`,
   fixed seed) is the measured configuration; per-page cost
   is local compute only.
5. **Nothing else moves.** Tier 0 templates remain the floor
   and fallback; Tier 3 consent escalation is unaffected; the
   `bonsai-*` model-choice entries now carry the exact pinned
   sizes as measured scores, and no gate score is promoted
   into that data by this spike (same restraint as ADR 0025).

## Consequences

- ADR 0013's Tier 2 outcome column is amended: the component
  tier passes its pre-registered gates on upstream llama.cpp
  with the 1-bit 4B as the recommended pin. Tier 2 joins
  Tier 1 as a measured voice; neither carries authority.
- The advisory surface now has a measured cross-platform
  voice for the first time: where no OS model exists, an
  explicit ~0.57 GB component download plus an upstream
  llama.cpp install provides the same verified verbalisation
  contract, at Tier 0 latency cost per page of roughly
  1.4–1.9 s median on the reference machine.
- Re-gate procedure is the shipped runner
  (`cargo run -p spiral-agent --example advisory_bonsai_eval`)
  against the same constants, per candidate. Re-gate triggers:
  model or llama.cpp revision change, prompt/parser change,
  non-Metal platform claims, or candidate substitution.
- A resident `llama-server` behind `LlamaCppProvider` would
  amortise the per-page model load included above; that
  variant is unmeasured and remains a recorded optimisation,
  not a requirement — the subprocess numbers already pass.

## Wiring

Implemented by **M2-25** (`crates/spiral-agent/src/
advisory_bonsai.rs` + `provider.rs` `LlamaCppProvider`,
consumed by `crates/spiral-browser/src/agent.rs` as
`component_voice` / `verbalise_assessment_component` /
`llama_cpp_client`); evidence in
`docs/research/2026-12-advisory-tier2-bonsai.md`. Component
install/update UX in the shell and real-page replay remain
follow-on work (research note, "Left open").
