---
id: M3-20
title: Agent trust derived from the page, and an MCP client token
status: done
branch: task/M3-20
agent: opencode/muse-ember-1.1
depends_on:
  - M2-21
  - M2-29
owns:
  - crates/spiral-agent/src/policy.rs
  - crates/spiral-agent/src/gate.rs
  - crates/spiral-agent/src/trust.rs
  - crates/spiral-agent/src/lib.rs
  - crates/spiral-browser/src/mcp.rs
  - crates/spiral-browser/src/agent.rs
  - crates/spiral-browser/tests/agent_trust_from_origin.rs
  - crates/spiral-browser/tests/mcp_http.rs
  - tasks/M3-20-agent-trust-from-origin.md
  - docs/decisions/
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test agent_trust_from_origin"
  - "cargo test -p spiral-browser --test mcp_http http_requires_bearer_token"
  - "just check"
---

# M3-20 — Agent trust derived from the page, and an MCP client token

Integration wave I-3 (ADR 0033; audit findings D4, D6).

1. **Trust from the page.** `McpBridge` passes the `trust` it was
   built with on every call (`self.trust`), so a bridge built
   `Trusted` stays trusted after navigating to an attacker's page:
   the indirect prompt-injection case Pillar 1 exists for. Nothing
   maps an origin to `OriginTrust`. Add a pure classifier
   (`spiral_agent::trust::classify(current_origin, redirect_final,
   operator_trusted_origins) -> OriginTrust`) and call it per tool
   call; the bridge keeps only the operator's list of trusted
   origins. Unknown, opaque or unparseable origins are `Untrusted`
   (fail closed). The trust used is recorded in the ledger entry.
2. **MCP client token.** The loopback Streamable HTTP transport has
   Host/Origin checks but no client authentication, so any local
   process (other users included) can open a session. Generate a
   per-launch 256-bit token from `spiral-crypto`, require it as a
   `Bearer` header (constant-time compare), and print it once to
   the operator, never to logs at info level.

## Integration sketch

MCP client → (`stdio` | loopback HTTP + Bearer) → `McpHandler` →
`McpBridge::call_tool_inner` → `trust::classify(session origin,
redirect-final URL, operator list)` → `EnforcementGate::authorize`
→ execute or Ask. Boundary: model/agent ↔ browser. Policy: the
existing trust × mode matrix (`policy.rs`), unchanged.

## Reachability

`McpBridge::serve_stdio` / `serve_http_loopback` are not started by
the binary today (off by default, M2-29); reachability is the MCP
handler path above, which the tests drive end to end.
`agent_trust_from_origin.rs`: a bridge whose operator list trusts
origin A navigates to untrusted origin B; a mutating tool is then
denied, and returns to Ask after navigating back to A.
`http_requires_bearer_token`: no token → 401 before any MCP
handling; wrong token → 401; right token → session opens.

## Result

Done 2026-12-21 (wave I-3; implemented by a dispatched subagent
following `spiral-task-loop`, reviewed and handed in by the
orchestrator — see deviation note).

- `spiral_agent::trust::classify`: effective origin (redirect-final
  when present, else current) parsed and compared by serialised
  origin against the operator list; `Trusted` only on enrolment,
  everything else (unknown/opaque/unparseable/unenrolled) fails
  closed to `Untrusted`, with no fallback to the requested origin
  after a redirect. Bridge holds only the operator list and
  re-classifies per call (including released-approval retries,
  which refuse to spend on an untrusted page); the trust actually
  used is recorded in the hash-covered ledger outcome.
- Loopback MCP HTTP: per-launch 256-bit token minted from
  `spiral-crypto` (helper in `spiral-agent::trust` since
  `spiral-browser` has no crypto dep — ADR 0036), required as
  `Authorization: Bearer`, constant-time compared, 401 before any
  MCP handling; printed once to stderr at startup, never logged
  or ledgered; generation failure refuses startup. Stdio unchanged.
- Commands: `cargo test -p spiral-agent --lib trust` — 8 passed;
  `cargo test -p spiral-agent` — 176+24 passed;
  `--test agent_trust_from_origin` — 3 passed;
  `--test mcp_http http_requires_bearer_token` — 1 passed;
  `--test mcp_http` — 2 passed; `--test mcp_stdio` — 1 passed
  (after hand-in fix below); `just check` — ALL GREEN.
- Review fix round 1: `SECURITY.md` no longer claims M3-22 is
  enforced (it merges separately; the clause returns at wave
  close), and trust derivation now holds the session guard
  across classify→authorise→execute (`execute_tool` takes the
  guard), closing the concurrent-navigate TOCTOU window. No
  deterministic interleave test added: the pre-fix window sits
  between two lock acquisitions with no await point, so it is
  not reliably hittable from a test; the sequential suites cover
  the trust behaviour itself.
- Deviations outside `owns:` (orchestrator hand-in, recorded per
  AGENTS §4): `tests/mcp_stdio.rs` one-line call-site update for
  the new bridge constructor (compile-required; keeping a
  sticky-trust shim would re-ship the removed vulnerability);
  `SECURITY.md` "Not enforced yet" paragraph corrected for
  M3-19/M3-20 (doc-drift accuracy).
- Left over: none new. `serve_stdio`/`serve_http_loopback` remain
  off by default in the binary (M2-29 posture, unchanged); when a
  shell command wires them, the startup token print is the
  operator hand-off.
