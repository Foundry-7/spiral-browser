# ADR 0048 — WebDriver BiDi subset behind the agent gate

- **Date:** 2026-12-26
- **Status:** Accepted (implemented on branch `task/M3-05` for owner review; not yet merged)
- **Task:** M3-05
- **Builds on:** ADR 0008 (agent-safe browsing), ADR 0021
  (MCP enforcement in the browser process), ADR 0023 (MCP
  loopback HTTP transport), ADR 0036 (trust derived from the
  page; per-launch bearer token), ADR 0042 (agent sessions
  in renderer processes)

## Context

M2-18 deferred a WebDriver BiDi server subset to M3: the
standard local automation protocol, reusing the MCP
bridge's page-session primitives and gate posture (ADR
0021's consequences name it as a later packet). Since then
the bridge gained renderer-backed sessions (M3-27), per-call
page-derived trust and a per-launch client token (M3-20),
and a loopback HTTP transport (M2-29) — everything a BiDi
server needs except the BiDi wire shape itself.

Two honest constraints shape the subset. First, BiDi must
never become an enforcement bypass: a second authorisation
path for the same effects would double the policy surface
(and its bugs). Second, several standard BiDi commands
(`script.evaluate`, element/pointer-resolved
`input.performActions`, multiple browsing contexts) have no
honest implementation over today's primitives: the gate has
no evaluate tool, the agent session resolves selectors not
element handles or coordinates, and it drives one page. A
subset that faked those would be worse than a subset that
refuses them by name.

## Decision

1. **One enforcement path, two transports.**
   `McpBridge::call_tool_gated` returns a transport-neutral
   outcome (executed / denied / approval-required / failed)
   from the single gate, per-call trust derivation and
   ledger. MCP formats it as a tool result (byte-identical
   texts to before M3-05); BiDi formats it as a
   success/error envelope. Pending approvals and operator
   releases live only in the bridge, in the browser
   process, as before.
2. **Loopback WebSocket, off by default, token-gated.**
   `BidiServer::serve_loopback` refuses non-loopback binds,
   mints a per-launch 256-bit bearer token (printed once to
   the operator's stderr, never logged or ledgered), and
   requires it — constant-time compared — before any
   upgrade, ahead of Host/Origin allowlist checks. Message
   payloads are capped at 1 MiB, the upgrade head at
   16 KiB with a 10-second read bound. Server-side RFC 6455
   framing sits in `bidi.rs`; the accept key reuses
   `spiral-network`'s vetted SHA-1/base64 helper.
3. **A named subset, refused by name outside it.**
   Implemented: `session.status`, `session.new`,
   `session.end`, `browsingContext.getTree`,
   `browsingContext.navigate`, plus the Spiral extension
   commands `browsingContext.snapshot`, `input.click`,
   `input.typeText` and `input.submitForm` (selector-based,
   mirroring the MCP tools; the standard modules that
   would carry them need element handles this session does
   not have). Standard commands outside the subset answer
   `unsupported operation`; unrecognised methods answer
   `unknown command`; neither executes anything.
4. **Recorded deviations from the W3C text** (subset, not
   conformance): exactly one browsing context (no
   create/close; a wrong context id answers `no such
   browsing context`); `session.new` accepts only an empty
   capabilities object and returns `{}`; `session.end`
   ends the BiDi session without unloading the bridge's
   page (the embedder owns the page session); navigation
   is synchronous-complete only (`wait` absent or
   `"complete"`; anything else is `invalid argument`) and
   returns `navigation: null` because the agent session
   exposes no navigation id; the subset emits no events.
5. **Gate outcomes in BiDi dress.** Executed → success.
   Denied and failed executions → error `unknown error`
   carrying the gate's own text (`denied by policy: …` or
   the session error): the BiDi error registry has no
   policy-denial code, and inventing one risks client
   rejection, so the message text carries the reason.
   Approval-required (Ask) → the same error code with the
   approval JSON (`approval_required`, `approval_ref`,
   `summary`, `reason`) as the message; the client retries
   the same command with the extension param `approvalRef`
   after the browser-process operator grants the reference
   via `McpBridge::operator_grant`. Presenting a reference
   without a grant executes nothing — the gate
   re-authorises, exactly as over MCP. `send_message` (the
   egress tool) has no BiDi analogue in the subset.

## Consequences

- A local BiDi-shaped client can browse, navigate,
  snapshot and act on the renderer-backed session behind
  the same gate, trust derivation and ledger as MCP;
  `bidi_drives_shell.rs` proves navigate/snapshot/click on
  an enrolled origin (Ask → grant → executed) and Deny with
  nothing executed on an unenrolled origin, plus the
  handshake refusals (401/403) and the named subset
  refusals, over a real socket.
- Standard BiDi clients that lean on `script.evaluate` or
  `input.performActions` will be refused by name today;
  those commands need gated renderer paths of their own
  (M3-87), not BiDi-layer shortcuts.
- Starting the server from the shipped binary — profile
  and ledger configuration, trusted-origin enrolment, and
  the operator approval prompt a grant needs — is M3-86,
  mirroring M3-61 for MCP. Until then the embedder-facing
  API (`BidiServer::serve_loopback` over an `McpBridge`)
  is the reachability path, as it was for MCP HTTP.

## Alternatives rejected

- **A BiDi-only gate or a gate bypass for "trusted local
  automation"**: a second enforcement path doubles the
  audit surface and breaks the pillar-1 claim that every
  local surface sits behind the same gate (ADR 0021).
- **Faking `script.evaluate` / `performActions`**: no
  gated tool exists to authorise them, and a socket-layer
  shortcut would run page script or synthesise input
  outside the ledger. Refusal by name is the subset.
- **axum's `ws` feature for the upgrade**: pulls a new
  dependency tree (tokio-tungstenite et al.) for one
  endpoint; bounded in-module framing reuses the vetted
  accept-key helper and is covered by duplex unit tests.

## Wiring

Implemented by **M3-05** (`crates/spiral-browser/src/bidi.rs`;
the shared gated outcome in `src/mcp.rs`; integration test
`tests/bidi_drives_shell.rs`). Open wiring, recorded not
claimed: binary/window start with the operator approval
prompt (M3-86); multiple contexts, navigation ids and
events, gated `script.evaluate`, and standard input actions
(M3-87).
