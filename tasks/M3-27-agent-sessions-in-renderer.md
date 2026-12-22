---
id: M3-27
title: Agent and MCP page sessions in renderer processes
status: done
branch: task/M3-27
agent: opencode/muse-ember-1.1
depends_on:
  - M3-19
  - M3-20
owns:
  - crates/spiral-browser/src/mcp.rs
  - crates/spiral-browser/src/agent.rs
  - crates/spiral-browser/src/bin/spiral-renderer.rs
  - crates/spiral-browser/tests/mcp_stdio.rs
  - crates/spiral-browser/tests/mcp_http.rs
  - crates/spiral-browser/tests/agent_session_isolation.rs
  - crates/spiral-core/src/
  - tasks/M3-27-agent-sessions-in-renderer.md
  - docs/decisions/
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test agent_session_isolation"
  - "just check"
---

# M3-27 — Agent and MCP page sessions in renderer processes

Leftover of M3-19, ticketed per ADR 0033 rule 4. `PageSession`
(the MCP bridge's stored-DOM session) fetches and parses agent
pages in the browser process. Agent-visited pages are the most
hostile input the browser sees.

## Goal

MCP/agent page sessions use the same per-site renderer path as the
shell: navigate, snapshot, click, type and submit become renderer
IPC requests; the gate and the ledger stay in the browser process
(enforcement never moves into the untrusted process).

Deviation (recorded before coding, compile-required):
`crates/spiral-browser/src/event_loop.rs` gains one
match arm for the new `AgentResult` variant it cannot
otherwise compile against, and
`crates/spiral-browser/tests/agent_trust_from_origin.rs`
(also outside `owns:`) gets the constructor/async updates
its bridge-session construction needs. Neither changes
behaviour beyond receiving the new session type.

Deviation (review round 1, recorded before coding):
`crates/spiral-network/src/policy.rs` gains a
`CspFetchKind::Form` variant (form-action chain) so a
renderer POST submission is judged by `form-action`
under a subresource purpose instead of the previous
document's `script-src` context or a grant-less
navigation purpose. Outside `owns:`; the alternative
(renderer-side policy workarounds) misjudges the fetch.

## Integration sketch

MCP client → `McpBridge::call_tool_inner` → gate decides in the
browser process → tool effect sent to the site's renderer over IPC
→ renderer acts on its DOM and returns a result (snapshot text,
page signals) → browser process ledgers and replies. Boundary:
browser ↔ renderer, and agent ↔ browser (unchanged).

## Reachability

As the integration sketch (MCP handler path; the transports stay
off by default). `agent_session_isolation.rs` drives an
`AgentPageSession` directly: navigate spawns a renderer for the
site, snapshot/click/type/submit return facts produced in that
process, and the browser process never parses the page bytes.
Bridge-level flows (gate, approvals, trust, ledger) over the
same session type are covered by `mcp_stdio.rs`, `mcp_http.rs`
and `agent_trust_from_origin.rs`.

## Result

Done 2026-12-22 (wave I-4; ADR 0042).

- **`AgentPageSession` (new, `mcp.rs`):** owns a worker
  thread running a `RendererHost` on its own
  current-thread runtime (the shell host-worker pattern),
  with production confined broker egress. `McpBridge`
  now holds this session type; classification, gate,
  approvals and ledger code are unchanged and still run
  in the browser process under the same session guard.
  The old `PageSession` remains for the shell's trusted
  fixture surfaces only.
- **IPC protocol v5 (`spiral-core`):** `AgentRequest` /
  `AgentResult` with typed outcomes (snapshot, signals,
  attribute, click/type messages, submit plans) and
  typed errors reconstructed into the identical
  `McpSessionError` variants browser-side. Navigate
  reuses the shell's ensure→Frame→NavigateComplete
  drive. Form submission is two-phase: the renderer
  resolves the plan, GETs are driven by the browser as
  real navigations (broker grant covers the fetch —
  a renderer-internal GET fetch correctly refused by
  the broker in testing), POSTs run in the renderer.
- **Renderer (`spiral-renderer`):** agent actions run
  over the session DOM using helpers now shared with
  the in-process session (snapshot text, signals,
  selector find, click/type application, form fields).
  `send_message` stays a browser-process confined POST
  (no parsing; ADR 0042 decision 3).
- **Evidence:** `agent_session_isolation.rs` drives an
  agent session against a loopback server: navigate
  spawns exactly one renderer, snapshot/signals/click/
  type/submit all round-trip through it (post-submit
  snapshot shows the submitted page in the renderer).
  The existing `mcp_stdio`, `mcp_http` and
  `agent_trust_from_origin` suites now run over
  renderer-backed sessions unchanged in behaviour.
- Commands (exact): `cargo test -p spiral-browser
  --test agent_session_isolation --test mcp_stdio
  --test mcp_http --test agent_trust_from_origin` — 13
  passed across the four suites (7 isolation incl. the
  review regressions below). `just check` — ALL GREEN
  (see PR for the final run on this head).
  `bash scripts/doctor.sh` healthy at claim time.
- Review round 1 (cross-vendor REQUEST CHANGES; two
  blockers, both fixed with regression tests): a failed
  cross-site navigation now rolls the tab binding back
  to the last committed page (or clears to no-page) so
  browser trust facts and the acting renderer always
  agree, with typed navigation errors recalled after
  the bare completion; POST form submission runs under
  a `form-action` fetch kind (new `CspFetchKind::Form`,
  deviation recorded above) instead of the previous
  document's `script-src` context, restores that
  context on failure, and installs the response's own
  document context and scripts on success. The
  `loaded {url}` message drops the old byte count
  (the worker does not retain the body); HSTS recorded
  by a POST persists on the tab session's next shell
  navigation.
- Review round 2 (cross-vendor REQUEST CHANGES; three
  blockers, fixed with regression tests): failed
  navigations restore the retained page's document
  security context (renderer-side snapshot/restore,
  incl. render-failure rollback of DOM/URL/context);
  the worker tracks POST-committed pages and rollback
  now re-drives the committed page unconditionally
  (same-site failures included); `form-action` is
  judged for GET submissions before driving, and the
  `Form` fetch-kind chain is `form-action` only (no
  `default-src` fallback, matching
  `csp_allows_form_action`). POST responses now also
  run their page scripts and install their own
  document context; the previous context is restored
  on POST parse failure.
- Deviations (recorded under Goal before coding):
  one `event_loop.rs` match arm for the new variant;
  `agent_trust_from_origin.rs` constructor/async updates;
  `CspFetchKind::Form` in `spiral-network` (round 1).
  `lib.rs` untouched (tests use the `pub mod mcp` path).
- Left over → **M3-45**: broker-attested session origin
  for trust (renderer-reported final URL today);
  agent renderer profile persistence (in-memory default);
  retained event loop/input dispatch and the remaining
  page-script depth items already filed there.
