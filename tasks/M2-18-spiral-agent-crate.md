---
id: M2-18
title: Spiral agent crate — Miton-salvaged BYOM providers, grants, MCP
status: claimed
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
