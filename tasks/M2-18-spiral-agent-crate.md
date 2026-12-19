---
id: M2-18
title: Spiral agent crate — Miton-salvaged BYOM providers, grants, MCP
status: done
branch: task/M2-18
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on:
  - M1-03
owns:
  - crates/spiral-agent/
  - crates/spiral-browser/
  - crates/spiral-network/
  - crates/spiral-core/
  - Cargo.toml
  - Cargo.lock
  - deny.toml
  - docs/research/
  - docs/decisions/
accept:
  - "cargo test -p spiral-agent"
  - "cargo deny check"
  - "test -n \"$(find crates/spiral-agent -type f -name '*.rs' 2>/dev/null)\" && test -z \"$(find crates/spiral-agent -type f -name '*.rs' -exec grep -L ADR-0009 {} + 2>/dev/null)\""
  - "just check"
---

# M2-18 — Spiral agent crate (Miton salvage port)

Pillar 1's implementing task. Clean-room Rust port of Miton's agent
machinery into a new `spiral-agent` crate, guided by Miton's
specifications and test fixtures under the owner grant in ADR 0009.
Explicitly BYOM/BYOA: the browser ships no model; users bring an API
key (Anthropic, any OpenAI-compatible endpoint, Ollama local) or any
MCP/WebDriver-BiDi client. The crate is the enforcement half —
grants, approvals, ledger — never the model.

Scope, in order (effort per Dec-2026 salvage audits):
1. Shared contracts (message/tool/provider types over serde) —
   prerequisite for everything else.
2. Provider adapters over reqwest + eventsource-stream: Anthropic
   Messages (incl. thinking-block replay), OpenAI-compatible chat,
   Ollama (OpenAI-compat first; native NDJSON only if needed).
   Trial `genai` behind the trait; keep only if it clearly wins
   after TLS feature unification is tested. Pinned versions.
3. Policy/safety-net port: trust×mode capability matrix with
   mutating browser actions capped at "ask"; fail-closed unknown-tool
   handling; registry + JSON-Schema-subset validator.
4. Keychain vault via the `keyring` 4 meta-crate (mock store in
   tests; explicit Linux no-Secret-Service fallback). No Stronghold,
   no shelling out to platform CLI tools.
5. models.dev client (~300 lines): ETag/304 disk cache, stale-on-error,
   bundled snapshot fallback. No generated endpoint tables copied.
6. MCP server via official `rmcp` (pinned; stdio first, loopback
   Streamable HTTP with Host/Origin validation, off by default,
   per-tool consent) exposing engine navigation/snapshot/act tools
   behind the grant checker. Grant/approval/ledger enforcement
   lives in the browser process, not the client.
7. Fake-origin evaluation harness (fake mail/shop/bank with
   server-side canaries) + AgentDojo/WASP/Brave-PoC replays.
   Baselines FIRST (undefended vs plain tool_filter on identical
   suites), then an adaptive Best-of-N>=20 attacker who knows the
   policy, plus fault-injection directly against the enforcement
   API. Server-side state is the grader, never agent text.
8. Browser-process enforcement integration: parameter-bound
   approvals (hash of exact action parameters + grant + expiry,
   atomically consumed in the browser process) and the append-only
   tamper-evident egress ledger (write-ahead, hash-chained,
   digest-only payloads) wired into `spiral-browser` and
   `spiral-network` — the item-6 MCP server enforces through this,
   it does not hold enforcement itself. This wiring is also the
   crate's consumer for the orphan-exports audit (its own tests
   count meanwhile; M1-04 may tighten).
9. Cache/token heuristics (forge subset: stable-prefix cache
   directives, stable/volatile split, token estimates) and
   spend-window math re-derived from provider usage counters
   (Miton harness readers stay behind).

Kill gates are pre-registered in the audit (section 8): adaptive
high-severity ASR, utility drop, unledgered egress, approval counts.
Any trigger stops the pillar claim, not just the feature.
WebDriver BiDi server subset is a separate later packet (M3) — out
of scope here except the snapshot/act primitives it will reuse.
Programme estimate (audit §11): ~10-19 engineer-weeks for the MVP
slice — this is a multi-PR programme task, not a single PR.
Provenance (ADR-0009): every copied or ported file carries an origin notice recording its Miton source and this grant; no file enters the tree without it.

Sequencing note: this task's enforcement integration owns `spiral-network/` and `spiral-core/` paths also owned by todo tasks M2-10/M2-11 — claim after M2-10 and M2-11 land, or expect serialisation on the overlap (AGENTS §4.1). (Both have now landed: M2-10 PR #56, M2-11 PR #60.)

## Slicing (programme, owner-directed 2026-12-19)

The scope list above is a 10–19 engineer-week programme, not one
dispatch. This task's dispatch covers **Slice 1** only; the
remaining items become follow-on task files ticketed after
Slice 1 lands (each `depends_on: M2-18`), and the
`eval_harness` accept line is removed until the harness slice
re-adds it. Do not shallow-implement later slices to claim them
done.

**Slice 1 (this dispatch), items 1–4 + the enforcement core of 8:**

1. Shared contracts: message/tool/provider types over serde.
2. Provider adapters over reqwest + eventsource-stream:
   Anthropic Messages (incl. thinking-block replay),
   OpenAI-compatible chat, Ollama via its OpenAI-compatible
   endpoint. The `genai` trial is deferred to its own decision
   point (recorded, not silently dropped).
3. Policy/safety-net port: trust×mode capability matrix with
   mutating browser actions capped at "ask"; fail-closed
   unknown-tool handling; tool registry + JSON-Schema-subset
   validator.
4. Keychain vault via the `keyring` 4 meta-crate (mock store in
   tests; explicit Linux no-Secret-Service fallback). No
   Stronghold, no shelling out to platform CLI tools.
8-core. Enforcement types and browser-process consumption:
   parameter-bound approvals (hash of exact action parameters +
   grant + expiry, atomically consumed) and the append-only
   tamper-evident egress ledger (write-ahead, hash-chained,
   digest-only payloads) as crate APIs, consumed from
   `spiral-browser`/`spiral-network` (this wiring is the crate's
   orphan-audit consumer; installing `EgressPolicy::confined()`
   on the agent path is the M2-10 follow-up this slice lands).

**Follow-on slices (ticket after Slice 1 lands):** (5)
models.dev client; (6) MCP server via `rmcp` behind the grant
checker; (9) cache/token heuristics and spend-window math;
(7) fake-origin evaluation harness — baselines FIRST
(undefended vs plain `tool_filter` on identical suites), then
the adaptive Best-of-N≥20 attacker, plus fault injection
against the enforcement API. Kill gates (audit §8) apply per
slice; any trigger stops the pillar claim, not just the feature.

## Result — Slice 1

**Outcome: Slice 1 shipped (items 1–4 + enforcement core of 8);
follow-on slices (5/6/7/9) remain unticketed until this lands.**
The dispatched Ember run died during dependency-API research
(an external-directory permission rejection while reading
keyring sources under `~/.cargo`) before writing code; the
orchestrator completed Slice 1 manually in the same worktree
on the dispatched run's survey evidence (reqwest/keyring API
shapes were re-verified against the pinned sources via shell
reads). Recorded here per the established manual-completion
pattern.

What changed (all inside `owns:`):

- **New crate `spiral-agent`** (ADR-0009 header on every file):
  - `contracts.rs` — serde `Role`/`ContentBlock` (text, thinking
    with signature replay, tool use/result), `Message`,
    `ToolSpec` (with `ActionKind`), `ChatRequest`/`ChatResponse`,
    `Usage`, `StopReason`.
  - `provider.rs` — `LlmProvider` trait + Anthropic Messages
    (thinking-block replay, system extraction, tool_result turns),
    OpenAI-compatible chat (works for any compatible endpoint),
    and Ollama via its `/v1` OpenAI-compatible endpoint.
    `ProviderClient` is the only egress path: confined policy
    (`EgressPolicy::confined` restricted to the provider host)
    checked before send, reqwest redirects disabled (a redirect
    would leave the checked host), write-ahead digest-only
    ledger entries (pending → complete/error). Streaming via
    SSE (`bytes_stream().eventsource()`). API keys ride headers
    only and never enter errors or the ledger.
  - `policy.rs` — trust×mode capability matrix (exhaustively
    tested: mutating/egress/credential never auto-allowed,
    untrusted content denied every effectful action) + fail-closed
    `ToolRegistry`.
  - `schema.rs` — JSON-Schema-subset validator (`type`, `enum`,
    `const`, `required`, `properties`, `additionalProperties`,
    `items`, size bounds) with path-carrying errors; unsupported
    keywords ignored by documented subset semantics.
  - `vault.rs` — `KeyVault` trait over the `keyring` 4
    meta-crate (v1 `Entry`): `SystemKeyringVault` + `MockVault`
    test double. Linux without a Secret Service yields typed
    `Unavailable` with remediation text — never a plaintext
    fallback. Error strings never contain secret material.
  - `approval.rs` — parameter-bound approvals: token =
    SHA-256(tool ‖ canonical-params digest ‖ grant ‖ expiry),
    canonical JSON with recursive key sorting, atomic
    single-use consumption (`Replay` distinguished from
    `Unknown`), expiry, lazy sweep.
  - `ledger.rs` — append-only JSONL ledger: seq + prev-hash
    chain, SHA-256 per entry, payloads as digests only,
    write-ahead flush+sync_all, `open` verifies and refuses
    tampered history, `verify()` reports count.
  - `gate.rs` — `EnforcementGate::authorize` (unknown tool →
    Deny fail-closed; schema → Deny; matrix Allow/Ask/Deny;
    Ask mints a bound token) + `execute_approved` (consume +
    ledger digest). Browser-process enforcement point the MCP
    follow-on slice will sit behind, not hold itself.
- **`spiral-browser`**: new `agent` module — `AgentRuntime`
  (gate + ledger + default tool registry: navigate/snapshot
  read-tier, click/type_text/submit_form mutating, send_message
  egress), `confine_network_client` installing
  `Client::confine_egress()`, and vault-backed Anthropic /
  OpenAI-compatible client factories. This is the crate's
  orphan-audit consumer.
- **`spiral-network`**: `Client::confine_egress()` convenience
  installing `EgressPolicy::confined()` (the M2-10 follow-up:
  confined policy on the agent path, per hop).
- **Manifests**: workspace member + deps `serde_json`,
  `futures-util`, `reqwest 0.12` (default-features off;
  `rustls-tls-webpki-roots` = ring, `stream`, `json`, `http2` —
  no aws-lc/native-tls), `eventsource-stream 0.2`, `keyring 4`
  (v1 feature). `Cargo.lock` refreshed; `cargo deny check`
  clean. No dependency changes outside the new crate's needs.

Commands run (orchestrator completion, exact):

- `cargo test -p spiral-agent` — 28 passed (contracts, policy
  matrix exhausive, schema, vault mock, approvals incl.
  replay/tamper, ledger tamper/gap refusal, provider
  build/parse/stream fixtures, loopback-egress refusal).
- `cargo test -p spiral-agent -p spiral-browser -p spiral-network`
  — all green incl. 3 new browser-agent tests (gate decisions,
  confined-policy install, vault-key-required factory).
- `cargo deny check` — advisories/bans/licenses/sources ok.
- Provenance accept (every `.rs` carries ADR-0009) — pass.
- `just check` — first run failed on clippy (needless returns,
  dead fields → grant verified at consume + provider-model
  fallback, `AuthorizeCall` args struct, `expect_err`) and one
  orphan export (`validate_schema` alias removed; audit then
  0 orphans across 21 crates). Re-run: **ALL GREEN**.

Recorded deviations / deferred (not silently dropped):

- **`genai` trial**: deferred to its own decision point per
  the Slice 1 amendment; adapters are handwritten behind the
  trait so a later swap touches `provider.rs` only.
- **Ollama loopback**: the default confined policy refuses
  loopback (SSRF posture), so a local Ollama needs an explicit
  operator-chosen permissive policy via `with_egress` — by
  design, documented on `OllamaProvider::local`.
- **Streaming ledger**: "complete" is recorded when the stream
  opens (a lazily polled stream cannot write at drop); noted
  in `provider.rs`.
- **OpenAI thinking blocks**: dropped on OpenAI-compatible
  endpoints (no replay concept); replayed only on Anthropic.

Left open (follow-on slices, ticket after this lands):
models.dev client (5); MCP server via `rmcp` behind the gate
(6); fake-origin eval harness with baselines first (7);
cache/token heuristics + spend windows (9); kill gates in the
audit §8 apply per slice.
