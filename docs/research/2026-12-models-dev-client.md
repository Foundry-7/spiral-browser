# models.dev catalogue client — investigation and snapshot record (M2-20)

Date: 2026-12-19. Task: M2-20 (M2-18 follow-on slice 5).
Implementation: `crates/spiral-agent/src/models_dev.rs`;
decision record: `docs/decisions/0019-models-dev-catalogue-client.md`.

## Source and licence

The catalogue is fetched from `https://models.dev/api.json`
(models.dev, the community model database also used by
opencode). The upstream data is MIT-licensed (Copyright
(c) 2025 models.dev contributors, `anomalyco/models.dev`):
the bundled snapshot below is a portion of that data, and this
note carries the licence notice for it, as the MIT terms
require. No endpoint table in the client code is hand-copied
from models.dev: the client parses the upstream wire format,
and the snapshot is generated from the live document by the
pinned procedure in the next section.

## Full API surface (fix round, 2026-12-20)

Cross-vendor review of the first hand-in found the client
took only the default `GET /api.json`. The complete
upstream surface (anomalyco/models.dev README + live
checks 2026-12-20) and its coverage in `models_dev.rs`:

| Endpoint | Shipped client surface |
|---|---|
| `GET /api.json`, `?type=decision\|all\|<list>` | `catalogue_with_filter` / `fetch_raw_filtered` over `TypeFilter` (default view omits 116 `decision` models: 7,117,211 B default vs 7,191,997 B `type=all`, 332 providers / 10,430 models, ETag `a7cc3162dc96557d5ff858800436527f` = first 128 bits of body SHA-256 `a7cc3162…c7ff8a`) |
| `GET /models.json` (+`type`) | `refresh_models` → `parse_models_metadata` (719 canonical models at pin; typed core + raw-preserved benchmarks) |
| `GET /catalog.json` (+`type`) | `refresh_catalog` → `parse_catalog` (both maps, one fetch) |
| `GET /model-schema.json` (+`type`) | `refresh_model_schema` → `parse_model_schema` (10,314 published ids at pin) |
| `GET /logos/{provider}.svg` | `fetch_logo` (SVG-shape validated, 1 MiB cap, disk-cached, 404 typed) |
| `GET /experimental/v2.0/index.json` (+`include=`) | `refresh_v2_index` (334 entries at pin; hash/bytes/model_count/types validated) |
| `GET /experimental/v2.0/providers/{id}.json` | `fetch_v2_shard` — manifest integrity verified (byte length + 16-hex SHA-256 prefix) when an index is supplied; unknown id → typed `NotFound` |
| `GET /experimental/v2.0/api.json` (+`include=`) | `refresh_v2_catalogue` (whole v2 map through the shard parser; per-model raw object preserved whole) |
| `HEAD` + conditional requests (v2 + JSON endpoints) | `head()` metadata (ETag/length/type) plus `If-None-Match` revalidation on every GET path |

All of it rides the same confined models.dev-only egress
policy and write-ahead digest-only ledger as the catalogue
fetch. The bundled snapshot subset is unchanged by
`type=all` (anthropic/openai entries are byte-identical
between views; verified by regenerating through the updated
example: 332 providers / 10,430 models parse, subset equal).

## Pinned generation record

The shipped snapshot
(`crates/spiral-agent/src/models_dev_snapshot.json`, 98,845
bytes, providers `anthropic` and `openai`, 16 + 41 = 57
models) was generated on 2026-12-19 from an upstream body of:

- URL: `https://models.dev/api.json`
- ETag: `47f843f0e79d7375c5bd3f22b555de93` (strong form as
  observed on HEAD/GET; the client stores and echoes back
  whatever form the server sends, weak or strong)
- Body: 7,117,211 bytes, SHA-256
  `47f843f0e79d7375c5bd3f22b555de938db50b6f7e5eaa73e46d054f30756577`
  (the 32-hex ETag value is the first 128 bits of that
  SHA-256, verified against the `type=all` pin below)
- Full catalogue at that pin: 330 providers, 10,314 models —
  all of which the shipped parser accepts (verified by running
  the generation procedure below, which parses the full body
  before writing the subset).

### Regeneration procedure (pinned)

```
cargo run -p spiral-agent --example models_dev_snapshot -- \
  crates/spiral-agent/src/models_dev_snapshot.json <cache-dir>
```

The example fetches through `ModelsDevClient::fetch_raw`
(the shipped confined-egress path), validates the full body
with `parse_catalogue`, writes exactly the
`BUNDLED_PROVIDER_IDS` entries in upstream wire format
(pretty-printed, id order), and prints the source ETag, byte
count, and SHA-256 for this record. Regenerating is a
maintainer action: review the diff, update the pin numbers
above, and re-run `cargo test -p spiral-agent` (the bundled
snapshot test asserts the snapshot parses and carries exactly
the pinned provider ids).

Scope of the subset: `anthropic` and `openai` are the two
hosted adapters shipped in `crate::provider`
(`api_anthropic`, `api_openai`). Local Ollama publishes no
models.dev entry, and a custom OpenAI-compatible endpoint has
no bundled entry: both rely on the live catalogue or disk
cache, and the client surfaces the refresh error when neither
is available rather than inventing metadata.

## Wire shape observed (2026-12-19)

Top level: an object keyed by provider id. Provider:
`id`, `name`, `env` (string array), `npm`, `doc`, optional
`api`, `models`. Model (fields present on all 10,314 models
unless noted): `id`, `name`, `description`, `attachment`,
`reasoning`, `tool_call`, `release_date`, `last_updated`,
`modalities` (`input`/`output` string arrays; values observed:
`text`, `image`, `pdf`, `video`, `audio`),
`open_weights`, `limit` (`context`, `output` always;
`input` on ~20%). Optional: `family`, `temperature`,
`structured_output`, `knowledge`, `status`, `type`,
`canonical_model_id`, `cost` (~96%; `input`/`output` always
when present, plus `cache_read`, `cache_write`,
`input_audio`, `output_audio`, `reasoning`, and tiered forms
`tiers` / `context_over_200k`), `reasoning_options`
(`effort` with `values`, `toggle`, `budget_tokens` with
optional `min`/`max`), `interleaved` (boolean or
`{field}`), per-model `provider` override
(`api`/`npm`/`shape`), and `experimental`.

Two upstream sentinels the parser preserves verbatim:

- `limit` values of 0 (399 fields at the pin, on non-token
  models such as image generators): 0 means "no published
  token limit / not applicable upstream", never "unbounded".
  Picker code must treat 0 as unknown.
- `budget_tokens.min = -1` (for example `nvidia` models): an
  unbounded sentinel. Budget bounds are therefore signed in
  the typed model.

## Parse policy (fail-closed, never truncating)

- Required fields are required: identity (`id` matching the
  catalogue key, `name`), capability flags (`attachment`,
  `reasoning`, `tool_call`, `open_weights`), limits
  (`context`, `output`), modalities (non-empty input/output),
  dates, and — when `cost` is present — `cost.input` and
  `cost.output`. A recognised field present with the wrong
  type or shape is a typed `ModelsDevError::Parse` naming the
  provider, model, and field.
- Any malformed entry fails the whole catalogue. Nothing is
  skipped, and missing pricing stays absent (`None`), never
  zero rates.
- Forward compatibility without data loss: unknown top-level
  model fields are ignored; unknown modality strings survive
  as `Modality::Other`; unknown reasoning-option kinds survive
  whole as `ReasoningOption::Other`. Tiered pricing presence
  (`tiers` / `context_over_200k`) is surfaced as
  `ModelCost::has_tiered_pricing` instead of being dropped.
- Deliberately unmodelled (enumerated in ADR 0019):
  `experimental` mode pricing/body overrides, tiered rate
  values beyond their presence, and per-model `provider.body`
  overrides. None of these affect the picker fields this
  slice ships (limits, base rates, capability flags, endpoint
  strings).

## Cache, stale-on-error, egress, ledger

- Disk cache (`<cache_dir>/models-dev-cache.json`): JSON
  envelope with version, ETag, fetch time, SHA-256 of the raw
  body, and the body. A fresh 200 is fully parsed before the
  envelope replaces the old cache (tmp file + rename), so a
  parse failure can never poison the cache. On load, version
  and SHA-256 are verified and the body re-parsed; a corrupt
  or tampered cache is refused and recorded, never served.
- Refresh: conditional GET with the cached ETag. 200 →
  `Live`; 304 → `Revalidated` (cache served); any failure →
  last good cache (`Cache`) or bundled snapshot (`Bundled`),
  with the failure in `RefreshOutcome::refresh_error`. A 304
  with no usable cache is a typed `UnexpectedNotModified`
  failure served the same way — never an empty catalogue.
- Egress: production policy is confined, HTTPS-only, host
  allowlist exactly `models.dev`; redirects are never
  followed (a redirect would leave the checked host). The
  loopback `with_endpoint` constructor exists for tests and
  operator mirrors, mirroring `ProviderClient::with_egress`.
- Ledger: with a ledger attached, a write-ahead
  `models_dev_request` pending entry (digest of the endpoint)
  is durable before send, followed by a `models_dev_response`
  entry (`complete` / `not_modified` / `http_error` /
  `transport_error`, digest of the body). A recording failure
  aborts the send: no unledgered egress while ledgered. The
  ledger stores digests only, as in Slice 1 (tested).

## Kill gates (audit §8) for this slice

- Unledgered egress: impossible while a ledger is attached
  (write-ahead pending; failure aborts), and the egress
  refusal test asserts zero bytes reach a refused endpoint.
- Utility drop from stale metadata: stale data is always
  labelled (`CatalogueSource` + `refresh_error`), and the
  bundled snapshot is a dated pin, not a silent substitute.
  No trigger observed; picker wiring in the shell (outside
  this task's `owns:`) must keep surfacing the source label.
