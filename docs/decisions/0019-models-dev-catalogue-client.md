# ADR 0019 — models.dev catalogue client: ETag disk cache, stale-on-error, bundled snapshot

- **Date:** 2026-12-19
- **Status:** Accepted
- **Task:** M2-20 (models.dev client; M2-18 follow-on slice 5, audit item 5)
- **Refines:** `spiral-agent` Slice 1 (`ProviderClient` egress/ledger posture, ADR 0009 salvage scope)

## Context

M2-18 Slice 1 shipped the enforcement half of Pillar 1
(contracts, providers, policy, vault, approvals, ledger, gate)
and deferred the models.dev client. The provider picker and
request shaping need provider/model metadata — context and
output limits, base pricing, capability flags (tool calling,
reasoning, attachments, modalities), and endpoint shapes
(`api`, `npm`, `env`) — without the browser inventing numbers
or hand-maintaining endpoint tables that drift. models.dev
publishes exactly this catalogue at
`https://models.dev/api.json` (MIT-licensed data; see
`docs/research/2026-12-models-dev-client.md` for the pinned
generation record).

## Decision

**Ship a `ModelsDevClient` in `spiral-agent`**
(`crates/spiral-agent/src/models_dev.rs`) with four rules:

1. **Confined, ledgered egress.** Production fetches use the
   confined egress policy restricted to HTTPS and the single
   allowlisted host `models.dev`, with redirects never
   followed — the `ProviderClient` posture. With a ledger
   attached, a write-ahead digest-only pending entry precedes
   every send and a failure to record aborts the send, so
   unledgered egress is impossible while ledgered (kill gate).
2. **ETag/304 disk cache, validate-before-replace.** The cache
   envelope carries version, ETag, fetch time, and the body's
   SHA-256. A 200 body is fully parsed before it replaces the
   cache (tmp + rename); load verifies version, digest, and
   parse. Corrupt or tampered caches are refused and recorded,
   never served.
3. **Stale-on-error, always labelled.** Any refresh failure
   (transport, HTTP status, parse, egress, ledger) serves the
   last good disk cache, else the bundled snapshot, with the
   failure recorded in `RefreshOutcome::refresh_error` and the
   source in `CatalogueSource`. A 304 without a usable cache
   is a typed error the same way — never an empty catalogue.
4. **Fail-closed parsing, no silent truncation.** Required
   capability fields are required with checked types; any
   malformed provider or model fails the whole parse with a
   typed error naming provider, model, and field. Unknown
   modalities and reasoning-option kinds are preserved
   (`Other` variants) rather than dropped; tiered-pricing
   presence is surfaced as a flag. Upstream sentinels are
   preserved verbatim and documented: limit `0` means "no
   published token limit", budget bound `-1` means unbounded.

**Bundled snapshot:** a subset of the upstream document
(providers `anthropic` and `openai` — the hosted adapters this
crate ships; 57 models, 98,845 bytes at the 2026-12-19 pin),
shipped in-crate in upstream wire format so one parser serves
live bodies, cache bodies, and the snapshot. It is regenerated
only by the pinned procedure (the `models_dev_snapshot`
example, which fetches through the client's own path and
validates the full body before writing), recorded with source
ETag/SHA-256/byte counts in the research note. It is a dated
fallback pin, not a maintained endpoint table.

**Deliberately unmodelled**, because this slice's consumers
(the picker, request shaping) do not use them and modelling
them half-way would be worse than naming the gap:
`experimental` mode pricing and provider-body overrides,
tiered rate *values* (presence is surfaced),
per-model `provider.body` overrides, and `interleaved` beyond
its flag/field form. Extending the typed model is additive
when a consumer needs them.

## Consequences

- The picker can show limits, base rates, and capability
  flags for any catalogue provider from live data, cache, or
  the bundled pin — and can always tell which it is showing.
  Stale metadata therefore cannot masquerade as fresh
  (utility-drop kill gate addressed by labelling, not by
  pretending freshness).
- Full-catalogue validation at generation time (330
  providers / 10,314 models parsed at the pin) is the drift
  alarm: upstream shape changes fail the regeneration and
  fail refreshes into stale serving, loudly and typed, rather
  than silently degrading picker data.
- No new dependencies: the client reuses reqwest (rustls),
  `spiral-net` egress policy, `spiral-crypto` SHA-256, and
  the Slice 1 ledger. `cargo deny check` is unaffected.
- Shell wiring (provider picker surface, cache-directory
  choice, ledger attachment in `spiral-browser`) is outside
  M2-20's `owns:` and remains the consumer's job; the client
  ships with its source labelling so that wiring cannot
  present stale data as live by accident.

## Addendum (2026-12-20, cross-vendor fix round)

Review found the first hand-in took only the default
`GET /api.json`. The client now covers the full upstream
surface through the same confined/ledgered path: `?type=`
filters (`decision`/`all`/lists), `models.json`,
`catalog.json`, `model-schema.json`, provider logos, and
the experimental v2 index/shards/whole-catalogue with
manifest integrity verification (byte length + 16-hex
SHA-256 prefix) and `include=` for hidden plan providers,
plus HEAD metadata. The v2 shard's evolving nested shapes
are preserved whole per model (`raw`) behind a typed
identity/limits core, so experimental drift cannot silently
drop published fields. Details and pins:
`docs/research/2026-12-models-dev-client.md` § "Full API
surface".

## Wiring

Implemented by **M2-20** (`crates/spiral-agent/src/models_dev.rs`,
`models_dev_snapshot.json`, `examples/models_dev_snapshot.rs`;
module + re-exports in `lib.rs`). Open wiring, recorded not
claimed: `spiral-browser` construction of the client (cache
dir under the profile, ledger attachment, picker UI
consumption of `CatalogueSource`/`refresh_error`).
