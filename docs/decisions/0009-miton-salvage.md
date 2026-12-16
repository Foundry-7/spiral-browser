# ADR 0009 — Miton salvage: owner grant, copy/port/leave dispositions

- **Date:** 2026-12-17
- **Status:** Accepted
- **Context evidence:** salvage feasibility audits of Miton
  (`/Users/james/Miton` at audit time): TS package coupling/size
  analysis, Rust `src-tauri` inventory, dispatcher dependency graph,
  and the Dec-2026 Rust ecosystem review (`rmcp`, `keyring`,
  `genai`, `eventsource-stream`).

## Context

Miton the product is discontinued by its owner. Its codebase
(AGPL-3.0-or-later, `package.json` + root `LICENSE`) cannot enter
this MPL-2.0 tree without the rights holder's permission. The
owner — FoundrySeven, copyright holder of both Miton and Spiral —
stated in the Spiral session record (2026-12-16/17) that Miton is
his, is dead as a product, and that its parts are free to take into
Spiral. This ADR records that grant and the resulting dispositions
so distributors and future agents do not have to infer them.

## Decision

1. **Grant.** The owner grants the salvaged components listed below
   for inclusion in Spiral Browser (MPL-2.0) and for clean-room
   Rust reimplementation guided by their specifications and test
   fixtures. Components not listed remain under their existing
   terms and are not copied.
2. **Copy as-is (same runtime):**
   - `scripts/agent/*` + `scripts/agent.sh` dispatcher (Node
     builtins only) → task M0-05, adapted constants only.
   - Rust `apps/desktop/src-tauri/src/shell_confinement/` (8 files,
     0% Tauri-coupled) → `spiral-sandbox` under M2-13.
   - Rust `policy/path.rs` → download confinement under M2-13;
     `policy/network.rs` → egress confinement under M2-10.
   - Prompt/skill/manifest text assets → `agents/` under M0-05.
3. **Port as specification (clean-room Rust, Miton tests as
   fixtures):** provider adapters (Anthropic/OpenAI-compatible/
   Ollama), policy + safety-net grant logic, MCP protocol core,
   keychain-vault *pattern* (via the `keyring` crate — not Miton's
   shell-outs, not Stronghold/libsodium), cache/token heuristics,
   spend-window math. Implemented by task M2-18 (`spiral-agent`).
4. **Leave behind:** Miton UI surfaces, Tauri shell, billing/
   treasury/auth, catalogue/discovery product surface, generated
   endpoint tables (regenerated from models.dev at runtime),
   `subagent` roster system, `automaton`, and the ~169k LOC of
   Tauri-coupled Rust glue.
5. **Provenance:** every copied file carries a notice recording its
   origin (Miton, owner grant per this ADR); ported code records
   the fixture/spec source the same way. No file enters the tree
   without it.

## Consequences

- M0-05 (dispatcher), M2-13 (sandbox lift), M2-10 (network-egress
  confinement via `policy/network.rs`), and M2-18 (agent crate)
  are the only tasks authorised to take Miton material, each within
  its `owns:`.
- `cargo deny` remains the arbiter for any dependency that comes
  with a lift; AGPL-named dependencies stay banned.
- If the grant is ever disputed, copied files are the exposure —
  minimising verbatim surface (items 2–3 above) is the mitigation
  already chosen.

## Wiring

- Tasks: M0-05 (dispatcher copy), M2-13 (Rust confinement lift),
  M2-10 (`policy/network.rs` egress confinement), M2-18
  (TS→Rust port programme).
- Audit: `docs/research/2026-12-differentiator-audit.md` §11.
