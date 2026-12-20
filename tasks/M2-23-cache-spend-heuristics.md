---
id: M2-23
title: Cache/token heuristics and spend-window math
status: done
branch: task/M2-23
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on:
  - M2-18
owns:
  - crates/spiral-agent/
  - Cargo.toml
  - Cargo.lock
  - deny.toml
  - docs/research/
  - docs/decisions/
accept:
  - "cargo test -p spiral-agent"
  - "cargo deny check"
  - "just check"
---

# M2-23 — Cache/token heuristics + spend windows (M2-18 follow-on slice, item 9)

Follow-on to M2-18 Slice 1. Ticketed 2026-12-19 per the M2-18
slicing amendment (PR #71).

Scope (audit item 9): prompt-cache/token economics over the
M2-18 contracts, re-derived (the Miton harness readers stay
behind, per ADR-0009 dispositions):

- Stable-prefix cache directives and stable/volatile message
  splitting in request shaping for providers that support
  cache breakpoints; per-provider capability gating via
  metadata, never by provider-id string matching.
- Token estimates for budgeting (clearly labelled estimates,
  reconciled against provider `Usage` counters when present).
- Spend-window math (rolling windows, per-grant budgets)
  derived from provider usage counters, with the ledger as
  the audit source; window refusals are agent-visible typed
  errors, never silent truncation of the request.

Kill gates (audit §8) apply per slice. Provenance (ADR-0009):
every new `.rs` file carries the origin notice.

Sequencing note: the M2-18 follow-ons all own `crates/spiral-agent/` — claim serially, one at a time (AGENTS §4.1).

## Result

**Outcome: all three scope bullets shipped and wired;
no dependency changes.** Research note:
`docs/research/2026-12-cache-spend-heuristics.md`; decision:
ADR 0022 (`docs/decisions/0022-cache-spend-heuristics.md`,
index updated in `docs/decisions/README.md`).

What changed (all inside `owns:`; every new `.rs` file
carries the ADR-0009 provenance header):

- **`prompt_cache.rs` (new)** — `ProviderCapabilities`
  metadata, `CachePolicy` (volatile tail, default 1),
  `plan_prompt_cache` stable/volatile split with pinned
  rules: system prefix always stable; breakpoint only when
  capabilities support it *and* the estimated stable prefix
  meets the provider floor; target priority last stable
  message with content → system → tools. Gating consults the
  capabilities value only — no provider-id string matching
  anywhere (pinned both directions by tests).
- **`token_estimates.rs` (new)** — `TokenEstimate` carrying
  `EstimateBasis::CharsPerFour` (ceil(chars/4) per span plus
  fixed per-message/per-tool overheads), request/message/tool
  estimators, `reconcile_usage` signed drift against `Usage`
  (zero counters = unreported), and `calibration_summary`
  over reported samples only.
- **`spend_window.rs` (new)** — integer micro-USD pricing at
  catalogue base rates (`price_usage` cache-aware,
  `price_projected`, `project_request_microusd`); missing
  rates for non-zero classes and malformed counter subsets
  are typed errors, never zero pricing. `SpendTracker`
  rolling half-open `(now − window, now]` per-grant windows:
  `check` admits only when rolling sum + projection fits
  (typed `WindowExceeded` with full arithmetic, mutates
  nothing — never silent truncation); `record` always lands
  actuals; `from_ledger` rebuilds from the verified ledger.
- **`contracts.rs`** — `Usage` gains `cache_read_tokens` /
  `cache_write_tokens` under a subsets-of-input invariant
  plus checked `uncached_input_tokens()`; legacy JSON still
  deserialises (serde defaults).
- **`ledger.rs`** — spend entries carry typed
  `spend_microusd` / token fields (`append_spend_at`);
  hash extension is conditional so pre-spend entries hash
  and serialise byte-identically (migration pinned by test).
- **`provider.rs`** — `LlmProvider::capabilities()` (default
  unsupported) and `build_body_with_plan()` (default ignores
  plan); Anthropic advertises ephemeral breakpoints at the
  1024-token estimated floor and emits exactly one planned
  breakpoint, OpenAI-compatible/Ollama emit none; parsers
  normalise cache counters (Anthropic disjoint summed in,
  OpenAI subset direct, oversized subset = parse error);
  `ProviderClient::with_cache_policy` (opt-in shaping;
  unset = byte-identical legacy bodies) and
  `with_spend` (pre-flight projection check before send —
  refusal ledgered as `spend_refused`, zero bytes sent —
  priced actuals recorded after, admitted projection
  recorded on parse failure/counterless responses);
  `ProviderError::Spend` typed variant. `stream()` gates
  entry only (actuals arrive on caller-polled `Done`
  events; recorded limitation).
- **`lib.rs`** — module declarations, re-exports, doc
  bullets. No `Cargo.toml`/`Cargo.lock`/`deny.toml` changes
  (no new dependencies).

Kill gates (audit §8): the zero-unledgered-egress row is
extended (cache directives ride the existing ledgered path;
spend refusals are ledger entries; spend records are
write-ahead) and pinned by loopback tests. ASR/utility/
approval rates are not re-measured and not claimed; no
cache savings, hit rates, or estimate accuracy are claimed
(no live provider measured — projections assume no cache
discount for that reason).

Commands run (exact, in order):

- `bash scripts/doctor.sh` — healthy (all checks ok).
- `cargo test -p spiral-agent` — first run failed to compile
  (one deref error in `spend_window.rs`, fixed); second run
  132 passed / 2 failed (two test-expectation bugs in the new
  tests, fixed — no production-code change); final runs
  **134 unit + 13 integration passed, 0 failed**.
- `cargo fmt` — applied (run after each code change batch).
- `cargo clippy -p spiral-agent --all-targets` — 3 warnings
  (`needless_question_mark` ×2, `assertions_on_constants` ×1),
  all fixed; re-verified clean inside `just check`.
- `cargo deny check` — advisories ok, bans ok, licences ok,
  sources ok (duplicate-entry warnings pre-existing upstream).
- `just check` — **ALL GREEN** (workspace fmt/clippy/tests/
  build; orphan audit: `spiral-agent OK (208 symbols, all
  wired)`; doc-drift OK). Run twice: after the main
  implementation and again after a final `record_spend`
  tightening (projection fallback now keys on missing input
  counters alone), both ALL GREEN, with
  `cargo test -p spiral-agent` re-passed between them.

Left open (recorded, not silently dropped):

- Browser wiring (`spiral-browser` construction: default-on
  cache policy, spend tracker/ledger attachment, catalogue
  cost supply, estimate-vs-counter picker display) — outside
  this task's `owns:`; client builders are the seam.
- Streaming actual recording from `Done` usage (caller step
  today) and Anthropic streaming cache counters (input
  already reported as 0 pre-existing).
- Tiered-pricing values and audio/reasoning rate splits stay
  unmodelled (ADR 0019); derived spend for tiered models is
  a base-rate floor with `has_tiered_pricing` visible.
- Production calibration of the estimator basis from
  reconciled pairs (drift is reported; acting on it needs
  measured data first).
