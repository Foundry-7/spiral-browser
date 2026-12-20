# Cache/token heuristics and spend windows (M2-23)

- **Date:** 2026-12-20
- **Task:** M2-23 (M2-18 follow-on slice, audit item 9)
- **Code:** `crates/spiral-agent/src/prompt_cache.rs`,
  `crates/spiral-agent/src/token_estimates.rs`,
  `crates/spiral-agent/src/spend_window.rs`, plus the seams in
  `contracts.rs` (`Usage` cache counters), `ledger.rs` (typed
  spend fields), and `provider.rs` (capability-gated
  breakpoints, shaped bodies, spend-wired client).
- **Decision record:** ADR 0022.

## What shipped

### Stable-prefix cache planning

`plan_prompt_cache` splits a request into a stable prefix and
a volatile tail and decides where one cache breakpoint
belongs. System prompt and system-role messages are always
prefix; the conversational tail (default: the latest message)
is always volatile. A breakpoint is emitted only when the
provider's capability metadata advertises breakpoint support
*and* the estimated stable prefix meets the provider's
minimum cacheable size. Target priority: last stable
message with content, then the system prefix, then the tool
definitions. No stable content, no breakpoint.

Gating is by metadata (`ProviderCapabilities`), never by
provider-id string matching — no code path compares a
provider id to decide about caching. The Anthropic adapter is
the only one advertising support today (ephemeral
breakpoints, 1024-token estimated floor, matching the
published provider minimum); OpenAI-compatible and Ollama
adapters advertise none and receive no directives, since
their prefix caching is automatic. Shaping is opt-in on the
client (`with_cache_policy`); unset preserves the pre-slice
request bytes exactly.

Planning reports and never mutilates: nothing is removed,
truncated, or reordered. That property is load-bearing for
the spend gate below.

### Token estimates, labelled and reconciled

`TokenEstimate` carries its basis (`EstimateBasis::CharsPerFour`)
everywhere, following the `ScoreProvenance` precedent: the
type cannot be mistaken for a provider counter. The heuristic
is ceil(characters/4) per span plus fixed per-message (4) and
per-tool (4) overhead allowances — an assumption, documented
as such. It is fair for English prose and understates dense
scripts several-fold; thinking blocks are counted (Anthropic
replays and bills them) even though OpenAI-compatible
endpoints drop them. `reconcile_usage` sets an estimate
against reported counters after the fact and reports signed
drift beside it; `calibration_summary` aggregates drift over
reported samples only. Nothing self-corrects silently.

### Spend windows from provider counters, ledger as audit source

`Usage` gained `cache_read_tokens` / `cache_write_tokens`
under one invariant (subsets of `input_tokens`); adapters
normalise (Anthropic's disjoint counters are summed in,
OpenAI's subset maps directly, oversized subsets are parse
errors). Pricing converts counters to integer micro-USD at
catalogue rates (`ModelCost`): cache shares at cache rates,
missing rates for non-zero token classes are typed errors,
never zero pricing. Base rates only — tiered-pricing models
are floored at base rates and `has_tiered_pricing` stays
visible for callers.

`SpendTracker` holds rolling per-grant windows over the
half-open interval `(now − window, now]`. `check` is the
pre-flight gate: rolling sum plus projection must fit, or a
typed `WindowExceeded` refusal carries every number. The
projection is deliberately conservative (base input rate, no
cache discount assumed, caller-chosen output reserve) because
no cache hit rate has been measured in this slice.
`record` is accounting: actuals always land, even past the
projection that admitted them.

The ledger is the audit source. Spend events append typed
fields (`spend_microusd`, `spend_input_tokens`,
`spend_output_tokens`) to hash-chained entries — amounts are
numbers, not payload content, so they are stored rather than
digested. `SpendTracker::from_ledger` verifies the chain and
rebuilds history from entries alone, so a restart cannot
launder budget; malformed spend-shaped entries fail the
rebuild. Hash migration is conditional: entries without spend
fields hash and serialise exactly as before, so existing
ledgers keep verifying.

Client wiring (`ProviderClient::with_spend`): projection is
checked before send, refusals are ledgered as
`spend_refused` and returned as typed `ProviderError::Spend`
with nothing transmitted; priced actuals are recorded after
the response, and a parse failure (or counter-less response)
records the admitted projection instead, so an unparseable
bill cannot drain the window uncounted. Cache policy and
spend compose independently.

## Kill gates (audit §8) for this slice

The Agent-pillar gate row applies: adaptive ASR ≤10%,
utility drop ≤15–20 pts, **zero unledgered egress**, ≤3
approvals/task median.

- **Unledgered egress:** untouched and extended. Cache
  directives ride the existing ledgered `ProviderClient`
  path (no new egress surface); spend refusals are themselves
  ledger entries before the typed error surfaces; spend
  records are write-ahead. Loopback tests pin: refused
  projection ⇒ zero bytes sent, one `spend_refused` entry,
  chain verifies.
- **ASR / utility / approvals:** not re-measured here and not
  claimed. This slice changes no gate decision, prompt, or
  tool surface; the M2-22 numbers stand. The eval harness
  remains the instrument if a future slice wires cache
  policy into the browser path by default.

No savings, hit-rate, or estimate-accuracy percentage is
claimed: no live provider was consulted in this slice, and
the heuristic's error is exactly what `reconcile_usage`
exists to measure per request in production.

## Deliberate limits and left open

- **Streaming spend recording** is caller-side: `stream()`
  gates entry but cannot record actuals (usage arrives on
  `Done` events after return); `complete()` is the recorded
  path. Anthropic streaming usage still reports input as 0
  (pre-existing), so streamed cache counters are unparsed.
- **Tiered pricing values** stay unmodelled (ADR 0019);
  derived spend for such models is a base-rate floor.
- **Audio/reasoning rate splits** are unpriced: `Usage` has
  no such counters, and inventing shares would fabricate
  amounts.
- **Browser wiring** (picker surfaces, profile cache
  directory, default-on cache policy, grant provisioning for
  spend windows) is outside this task's `owns:`; the client
  builders are the seam.
- **Estimator calibration in production** (feeding reconciled
  pairs back into the basis) is intentionally absent: the
  summary reports drift; acting on it needs measured data
  first.
