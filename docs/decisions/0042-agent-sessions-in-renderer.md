# ADR 0042 — Agent and MCP page sessions in renderer processes

- **Date:** 2026-12-22
- **Status:** Accepted (implemented on branch `task/M3-27` for owner review; not yet merged)
- **Task:** M3-27
- **Builds on:** ADR 0008 (hybrid isolation), ADR 0021 (MCP
  enforcement in the browser process), ADR 0033 (integration
  waves; this was the M3-19 leftover), ADR 0036 (trust derived
  per call), ADR 0041 (page scripts in the renderer)

## Context

The MCP bridge's `PageSession` fetched and parsed
agent-visited pages in the browser process — the most
hostile input the browser sees, running through the most
privileged process. The shell had already moved to
per-site renderer processes (M3-19) with the
security-policy suite (M3-22), confined spawn (M3-08) and
the socket broker (M3-34); agent sessions were the last
browser-process page path.

## Decision

1. **Tool effects run in the site's renderer; enforcement
   never leaves the browser.** `AgentPageSession` owns a
   dedicated worker thread running a `RendererHost` on its
   own current-thread runtime (mirroring the shell host
   worker). Navigate reuses the shell's
   ensure→Frame→NavigateComplete drive; snapshot, signals,
   attribute reads, click, type and form submission are
   one IPC request/result pair (`AgentRequest`/
   `AgentResult`, protocol v5) executed by the renderer
   over its DOM. Trust classification, the gate, approvals
   and the ledger are unchanged and stay in the browser
   process, under the same session guard (M3-20).
2. **Form submission is two-phase.** The renderer resolves
   a plan (method, target, encoded fields). GET plans are
   driven by the browser as real navigations, so the
   broker navigation grant covers the fetch; POSTs run in
   the renderer and adopt the parsed response there. (A
   renderer-internal GET fetch has no navigation grant and
   the broker rightly refuses it.)
3. **`send_message` stays a browser-process confined POST.**
   It parses no page bytes and changes no page state; the
   gate/ledger treatment is unchanged. All DOM-affecting
   tools moved.
4. **Session facts are renderer-reported.** Final URL,
   title, snapshot text and signals originate in the
   renderer (the browser never sees page bytes), and trust
   classification consumes the reported final URL as it
   consumed the fetched one before. A compromised renderer
   can lie about page facts — exactly as it can fabricate
   snapshot text — but connection policy (broker egress,
   Local Network Access) is enforced browser-side from
   broker-observed dials, never from renderer claims.
   Broker-attested origin hardening is filed in M3-45.
5. **The in-process `PageSession` remains for shell
   trusted surfaces only** (fixtures/`about:` find and
   titles). DOM operation helpers (snapshot text, signals,
   selector find, click/type application, form fields) are
   shared between it and the renderer binary.

## Consequences

- Agent-visited pages are fetched (via the broker),
  parsed, scripted and acted on only inside sandboxed
  renderer processes; the browser process holds no DOM
  for them.
- A bridge session owns renderer processes for its
  lifetime; dropping the session shuts the host down.
  Worker/device profile state is per-session in-memory
  unless an embedder passes a profile directory through
  `AgentRendererConfig` (M3-45 owns shell-profile sharing).
- Protocol v5: peers without the agent variants are
  refused at handshake.

## Alternatives rejected

- **Sharing the shell's host worker**: mixes shell and
  agent tabs/grants in one host and couples MCP lifetime
  to the window; a dedicated host per bridge session keeps
  the boundary and the lifecycle simple.
- **Renderer-side gate/ledger**: enforcement in the
  untrusted process is no enforcement (ADR 0021).
- **Syncing DOM snapshots back to the browser for tool
  logic**: reintroduces browser-side parsing authority
  over hostile bytes and stale-view divergence; the
  shared-helper split keeps all DOM logic renderer-side.

## Amendment 2026-12-23 (M3-49): navigations name their initiator

Driving GET forms as browser navigations lost the fact that a page
started them, so another site's `SameSite=Strict` cookies were sent.
`Navigate` now carries the initiating page (protocol v6), taken from
the browser's record of the committed page. The renderer's network
client compares its site with each hop's. No initiator means a typed
address, or an agent's `navigate` call.
