---
id: M2-18
title: Spiral agent crate — Miton-salvaged BYOM providers, grants, MCP
status: todo
branch:
agent:
depends_on:
  - M1-03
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
   server-side canaries) + AgentDojo/WASP/Brave-PoC replays;
   adaptive Best-of-N attacker who knows the policy.

Kill gates are pre-registered in the audit (section 8): adaptive
high-severity ASR, utility drop, unledgered egress, approval counts.
Any trigger stops the pillar claim, not just the feature.
WebDriver BiDi server subset is a separate later packet (M3) — out
of scope here except the snapshot/act primitives it will reuse.
