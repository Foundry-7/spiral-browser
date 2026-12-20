# ADR 0022 — Cache/token heuristics and spend windows: metadata-gated breakpoints, ledger-sourced rolling budgets

- **Date:** 2026-12-20
- **Status:** Accepted
- **Task:** M2-23 (cache/token heuristics and spend-window math; M2-18 follow-on slice, audit item 9)
- **Refines:** `spiral-agent` Slice 1 (`ProviderClient` egress/ledger posture, ADR 0009 salvage scope); consumes M2-20 catalogue pricing (`ModelCost`, ADR 0019)
- **Research note:** `docs/research/2026-12-cache-spend-heuristics.md`

## Context

M2-18 Slice 1 shipped provider adapters behind
`ProviderClient` with confined egress and a write-ahead
ledger, but no prompt-cache shaping, no token budgeting
beyond raw `Usage` counters, and no spend enforcement. The
M2-18 programme's item 9 (cache/token heuristics and
spend-window math, “Miton harness readers stay behind” per
ADR 0009) needs three things without inventing measured
claims: stable-prefix cache directives for providers that
support breakpoints, token estimates that cannot masquerade
as counters, and per-grant rolling spend budgets derived
from provider usage counters with the ledger as audit
source. Refusals must be agent-visible typed errors —
silently truncating a request to fit a budget would trade a
visible denial for invisible behaviour change.

## Decision

**Ship three cooperating modules in `spiral-agent`** with
four rules:

1. **Capability metadata gates cache directives, never
   provider-id strings.** `LlmProvider::capabilities()`
   (default unsupported) advertises breakpoint support and
   an estimated-token floor; the provider-neutral planner
   (`prompt_cache::plan_prompt_cache`) consults only that
   value plus the caller's volatile-tail policy. The
   Anthropic adapter advertises ephemeral breakpoints at a
   1024-token estimated floor and emits exactly one planned
   breakpoint (last stable message with content, else
   system prefix, else tools); OpenAI-compatible/Ollama
   adapters advertise none and ignore plans. Client shaping
   is opt-in (`with_cache_policy`), preserving prior request
   bytes when unset. Planning never removes or reorders
   content.
2. **Estimates are labelled by type and reconciled, never
   corrected silently.** `TokenEstimate` carries its
   `EstimateBasis` (chars/4 heuristic plus fixed overheads);
   `reconcile_usage` reports signed drift against provider
   `Usage` counters, with zero counters treated as
   unreported. `Usage` gains cache counters under a
   subsets-of-input invariant that adapters normalise onto.
3. **Spend windows are rolling, per-grant, and
   ledger-sourced.** Pricing converts counters to integer
   micro-USD at catalogue base rates (cache shares at cache
   rates; missing rates for non-zero classes are typed
   errors, never zero pricing). `SpendTracker::check`
   admits a projection only when the half-open rolling sum
   `(now − window, now]` plus projection fits the budget;
   refusal is a typed, numbers-carrying error and mutates
   nothing. `record` always lands actuals (accounting is
   not gating). Spend entries carry typed amount/counter
   fields in the hash-chained ledger — numbers, not payload
   content — so `from_ledger` rebuilds history across
   restarts and restarts cannot launder budget. The hash
   extension is conditional: pre-spend entries hash and
   serialise byte-identically (migration pinned by test).
4. **The client enforces before send and accounts after.**
   `ProviderClient::with_spend` projects (base rates, no
   assumed cache discount, caller output reserve) and
   refuses pre-flight with a ledgered `spend_refused`
   entry and zero transmission; priced actuals are recorded
   post-response, with the admitted projection recorded
   instead when the response is unparseable or counterless,
   so billed-but-unparsed calls cannot drain a window
   uncounted. Streaming gates entry; actual recording from
   `Done` usage is the caller's step (recorded limitation).

**Deliberately not claimed:** cache savings, hit rates, or
estimate accuracy. No live provider was measured in this
slice; projections assume no cache discount for exactly
that reason. Tiered-pricing values and audio/reasoning
splits stay unmodelled (ADR 0019); budgets for tiered
models are base-rate floors with the flag visible.

## Consequences

- Budget enforcement composes with the existing posture:
  egress check, then spend check, then write-ahead pending
  entry, then wire. A spend refusal is auditable in the
  same chain as the calls it refused, and the audit row of
  the §8 kill gate is strengthened, not traded away.
- Restart safety: spend history rebuilds from the verified
  ledger; tampering with a recorded amount breaks the
  chain and refuses the rebuild before any amount is
  trusted. Malformed spend-shaped entries fail typed.
- Estimator error is visible per request
  (`reconcile_usage`) and in aggregate
  (`calibration_summary`) instead of being baked into
  budgets silently; dense-script underestimation is the
  documented blind spot the reconciliation exists to catch.
- No new dependencies: pricing reuses the M2-20 catalogue
  types, hashing reuses `spiral-crypto`, persistence reuses
  the Slice 1 ledger. `cargo deny check` is unaffected.
- Browser wiring (default-on cache policy, grant/spend
  provisioning, picker display of estimates vs counters and
  window state) is outside M2-23's `owns:` and remains the
  consumer's job; builders and snapshot types are the seam.

## Wiring

Implemented by **M2-23** (`crates/spiral-agent/src/prompt_cache.rs`,
`crates/spiral-agent/src/token_estimates.rs`,
`crates/spiral-agent/src/spend_window.rs`; `Usage` cache
counters in `contracts.rs`; typed spend fields +
`append_spend_at` in `ledger.rs`; `capabilities` /
`build_body_with_plan`, shaped bodies, and
`with_cache_policy` / `with_spend` in `provider.rs`;
re-exports in `lib.rs`). Open wiring, recorded not claimed:
`spiral-browser` construction (cache policy default, spend
tracker + ledger attachment, catalogue cost supply),
streaming actual recording from `Done` usage, Anthropic
stream cache counters, and production calibration of the
estimator basis from reconciled pairs.
