# ADR 0036 — Agent trust derived from the page; MCP HTTP client token

- **Date:** 2026-12-21
- **Status:** Accepted
- **Task:** M3-20 (integration wave I-3; audit findings D4, D6)
- **Amends:** ADR 0021 (MCP server Slice 1) and ADR 0023
  (loopback HTTP transport); the trust×mode policy matrix
  (ADR 0009 salvage) is unchanged

## Context

Two trust-boundary holes sat on the MCP path into the
enforcement gate:

1. **Sticky bridge trust.** `McpBridge` was built with a fixed
   `OriginTrust` and passed that same value on every call
   (`self.trust`). A bridge built `Trusted` therefore stayed
   trusted after navigating to an attacker's page — the
   indirect prompt-injection case Pillar 1 exists for.
   Nothing mapped an origin to a trust level.
2. **Unauthenticated loopback HTTP.** The Streamable HTTP
   transport (ADR 0023) validated Host/Origin but had no
   client authentication, so any local process — other users
   included — could open a session and drive the same tools.

## Decision

**Trust is derived from the page, per tool call.** The bridge
keeps only the operator's enrolled-origin list (no fixed
trust level exists to go stale), and each call classifies the
session page through the pure `spiral_agent::trust::classify`
before the gate runs:

- The **redirect-final origin governs** when a redirect chain
  was resolved: content provenance is where the fetch
  settled, so a final origin that differs from the requested
  origin is judged on its own and never inherits the
  requested origin's enrolment — either direction. A
  supplied-but-unparseable or opaque final URL fails closed
  rather than falling back to current-origin trust.
- **Enrolled ⇒ `Trusted`; everything else ⇒ `Untrusted`.**
  No origin, an unparseable origin, an opaque origin
  (serialised `"null"`: `file:`, `mailto:`, non-tuple schemes,
  host-less URLs) and a parseable-but-unenrolled origin all
  fail closed. Origin comparison goes through the WHATWG
  parser (`spiral-core` `Url::serialised_origin`), so case
  and default ports normalise, and an operator entry carrying
  a path or default port still denotes its origin. Opaque
  origins enrol nothing, even if listed.
- Derivation is binary by design: `Unverified` remains the
  tier for callers carrying explicit provenance (the
  evaluation harness); page-derived trust has only the two
  honest values, enrolled or not. The
  [`policy.rs`](../../crates/spiral-agent/src/policy.rs)
  trust×mode matrix and its Ask/Deny semantics are unchanged.
- **The trust actually used is ledgered.** Executions record
  their outcome as `complete:trust=<Tier>` (the ledger entry
  shape and its hash chain are unchanged; the outcome string
  is hash-covered, so the recorded tier is tamper-evident).
  Denied and asked calls execute nothing and ledger nothing,
  as before.
- **Held approvals spend only on enrolled pages.** An
  approval minted and operator-granted on an enrolled origin
  refuses to execute after the session navigates to an
  unenrolled one (the approved selector could name a
  different element there); the token and its release stay
  intact, so navigating back and retrying still executes.

**The HTTP transport is client-authenticated.** Serving the
loopback transport mints a **per-launch 256-bit token** from
the system CSPRNG (`spiral-crypto` via
`spiral_agent::trust::generate_bearer_token`) and requires it
as `Authorization: Bearer <token>` on every request, compared
in constant time over content, **before any MCP handling**
(missing/wrong/malformed credential ⇒ bare 401, no session
opened, token never echoed). The token is printed **once to
the operator on stderr at startup** — never through the `log`
crate at info level, never ledgered, never in errors — and
returned to the embedding operator process as a secret.
Generation failure refuses startup entirely; there is no
unauthenticated fallback. The stdio transport is unchanged:
the process-spawn boundary is its credential.

## Consequences

- An agent driven to an attacker's page by prompt injection
  meets `Untrusted` from that call onward: mutating, egress
  and credential tools deny; reads and plain navigation keep
  their matrix auto-allow (navigation is how the operator —
  or the agent, back to safety — leaves).
- Operators enrol origins explicitly. A local dev server is
  trusted only once enrolled, deliberately: any local
  process can serve on loopback, so loopback alone earns no
  tier.
- Any local process that learns the token can drive the HTTP
  transport until the browser relaunches; token secrecy is
  the operator's process-boundary responsibility (the token
  is visible in the operator's own terminal and to no logs).
- The binary does not start either transport today (off by
  default, per ADR 0023); reachability is the MCP handler
  path the tests drive end to end.

## Wiring

Implemented by **M3-20**: `spiral_agent::trust`
(`crates/spiral-agent/src/trust.rs`), the gate's
trust-recording ledger variants
(`crates/spiral-agent/src/gate.rs`), the bridge rewire and
HTTP bearer gate (`crates/spiral-browser/src/mcp.rs`), with
tests in `tests/agent_trust_from_origin.rs` and
`tests/mcp_http.rs`. Shell enablement of the transports
remains the consumer's recorded decision (ADR 0023).
