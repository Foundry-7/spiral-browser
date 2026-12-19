# Decisions (ADRs)

New ADRs start at **0019** and live here. (0008 = three pillars
and bet dispositions; 0009 = Miton salvage grant and
dispositions; 0010 = crate consolidation; 0011 = Bet-1/Bet-4
measurement programme results; 0012 = single-owner URL/IDNA;
0013 = advisory-copilot architecture; 0014 = baseline JIT spike
outcome; 0015 = Wasm engine spike outcome; 0016 = advisory copilot Slice 1 outcome; 0017 = navigation-egress classification; 0018 = approval-fatigue approver sensitivity.) One decision per file: `NNNN-short-title.md`,
structured as Context / Decision / Consequences plus a
"Wiring" note naming the task that implements it (template:
`archive/2026-06-pre-consolidation/docs/decisions/0000-template.md`).

Pre-consolidation ADRs 0000–0007 (template, CSS parser fork,
Vortex posture, Gyre rename, resolver trait, filter-hook
architecture, image-decoder dep, i18n bet) are preserved verbatim
under `archive/2026-06-pre-consolidation/docs/decisions/`. The
bot-architecture ADR (0010) was drafted on the archived
`feature/bot-infra-step-2.13` branch and never landed on `main`;
0008–0011 are now in use on `main` (pillars; Miton salvage;
crate consolidation; Bet-1/Bet-4 measurement results), 0012 is
single-owner URL/IDNA in `spiral-core`, 0013 advisory-copilot architecture,
0014 baseline JIT spike outcome (local slots ship, Cranelift tier-up deferred),
0015 Wasm engine spike outcome (wasmi interim behind the Spiral
`WasmEngine` trait; Wasmtime deferred to re-gate conditions),
0016 advisory copilot Slice 1 outcome (Tier 0 floor measured
against ADR 0013's gates; model tiers deferred),
0017 navigation-egress classification (query-bearing
cross-origin navigations judged as egress; M2-22 residual
closed at zero utility cost),
0018 approval-fatigue approver sensitivity (pillar claim
qualified per approver model; budget adopted opt-in, grants
measured and not enabled, forwarding chain closed),
so 0019 onward is free (the archived bot
draft does not reserve a number there). Archived ADRs remain the record of why those choices
were made; where they conflict with `PLAN.md`, `PLAN.md` and
the newer ADR win.
