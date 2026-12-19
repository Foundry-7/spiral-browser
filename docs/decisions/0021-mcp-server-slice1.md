# ADR 0021 — MCP server Slice 1: rmcp stdio behind the gate

- **Date:** 2026-12-20
- **Status:** Accepted (Slice 1 ships; loopback HTTP deferred)
- **Task:** M2-21 (Slice 1 per the 2026-12-20 slicing amendment)
- **Depends on:** ADR 0009 (salvage), ADR 0017 (navigation
  egress), ADR 0018 (approval-fatigue sensitivity — the
  consent flow below is designed against its findings)

## Context

External MCP clients (IDEs, agent harnesses) need a way to
drive the browser — navigate, snapshot, act — without ever
holding enforcement authority. The M2-18 gate already decides
every effectful action browser-side; the open question was
the transport and consent shape for an *external* caller:
how does a mutating tool call ever execute, when the client
must never be able to approve its own call?

## Decision

**Embed `rmcp` 3.16 (pinned, Apache-2.0) as a stdio-only MCP
server in `spiral-browser`, with enforcement entirely in the
browser process.** Manual `ServerHandler` implementation (no
macros): `list_tools` projects the `AgentRuntime` registry,
`call_tool` routes through `EnforcementGate::authorize` and
executes effects against a `PageSession`.

Key choices:

- **No server-held enforcement state.** The MCP layer holds
  only pending approval references and the operator-release
  set; all authority (matrix, schema, broker, ledger) stays
  in `spiral-agent`'s gate. Unknown tools are a protocol
  error (`METHOD_NOT_FOUND`) at the handler layer *and* a
  gate Deny underneath — defence in depth, correct routing.
- **Operator-grant consent.** Gate `Ask` returns a tool
  error carrying the plain-language summary (M2-28
  `approval_context`), the reason, and an opaque approval
  reference (the token hash). Nothing executes until the
  browser-process operator releases that reference through
  `McpBridge::operator_grant`; the client then presents it
  as the reserved `__spiral_approval_ref` argument (stripped
  before gate schema validation; a `_meta` carrier was
  tried first and removed in review — rmcp routes wire
  `_meta` into `RequestContext`, so handler code never sees
  client keys there). A released reference consumes its
  stored token once, bound to tool *and* parameters;
  replay, parameter pivots and tool pivots fail typed, and
  the ledger records an approved execution only after its
  effect ran. This is the ADR 0018
  lesson applied: the human decision happens browser-side,
  in the operator's context, never delegated to the caller.
- **Real session effects, documented limits.** Navigate
  fetches through the confined client (production default)
  and parses; snapshot is the stored page's text outline
  (capped); click/type operate on the stored DOM with a
  documented selector subset (`tag`, `#id`, `.class`);
  submit_form resolves and performs GET/POST submissions
  through the confined client; send_message POSTs to the
  current origin's `/api/messages`. Trust/mode are bridge
  configuration (the page-content trust the session acts
  from), not client-chosen per call.
- **Stdio only this slice.** The loopback Streamable HTTP
  transport (Host/Origin validation, off by default) is
  priced as the follow-on task after Slice 1 lands: it adds
  a network-facing authn/authz surface (origin checks,
  session binding) that should not be rushed into the same
  change as the consent flow.

## Consequences

- An external MCP client can navigate and snapshot freely
  (Allow cells), and can execute mutating/egress tools only
  through a human operator grant in the browser process —
  the exact posture ADR 0018's fatigue sensitivity argues
  for (ask budgets remain available gate-side when the
  shell configures them).
- `PageSession` is a headless pass today: no rendering, no
  JS execution, no live tab binding. Wiring the real shell
  session (including supplying `redirect_final_url` from
  the resolved navigation chain, ADR 0017/0018) is shell
  work that reuses this bridge unchanged.
- `rmcp` features are pinned minimal (`server`, `client`,
  `transport-io`, `transport-async-rw` over
  default-features off): the HTTP transports are not
  compiled in until the follow-on slice needs them.
- Deny/unknown/schema failures are caller-visible tool
  errors; allowed and approved executions are ledgered by
  digest. `cargo deny check` clean with the new dependency.

## Wiring

Implemented by **M2-21** (`crates/spiral-browser/src/mcp.rs`,
integration tests in `crates/spiral-browser/tests/mcp_stdio.rs`).
Open wiring, recorded not claimed: live shell session
binding, redirect-final URL supply at the navigate seam,
loopback HTTP transport (follow-on task).
