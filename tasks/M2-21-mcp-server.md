---
id: M2-21
title: MCP server via rmcp behind the enforcement gate
status: claimed
branch: task/M2-21
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on:
  - M2-18
owns:
  - crates/spiral-agent/
  - crates/spiral-browser/
  - Cargo.toml
  - Cargo.lock
  - deny.toml
  - docs/research/
  - docs/decisions/
accept:
  - "cargo test -p spiral-agent"
  - "cargo test -p spiral-browser"
  - "cargo deny check"
  - "just check"
---

# M2-21 — MCP server (M2-18 follow-on slice, item 6)

Follow-on to M2-18 Slice 1. Ticketed 2026-12-19 per the M2-18
slicing amendment (PR #71).

Scope (audit item 6): an MCP server via the official `rmcp`
crate (pinned) exposing engine tools — navigation, snapshot,
act — to external MCP clients, **behind** the Slice 1
enforcement gate:

- Enforcement (policy matrix, parameter-bound approvals,
  egress ledger) lives in the browser process
  (`EnforcementGate`); the MCP server holds no enforcement
  state of its own and every tool call is authorised through
  the gate. Approvals are minted/consumed in-process; a client
  can never approve its own call.
- stdio transport first; loopback Streamable HTTP second, with
  Host/Origin validation, **off by default**, per-tool consent.
- Tool surface reuses the `AgentRuntime` default registry
  semantics (read/navigate vs mutating vs egress kinds); no new
  tool kinds without a policy-matrix entry and tests.
- Failure modes fail closed: unknown tool, schema violation,
  gate Deny, expired/replayed approval → typed MCP/tool error,
  ledgered by digest.

Kill gates (audit §8) apply per slice. Provenance (ADR-0009):
every new `.rs` file carries the origin notice.

Sequencing note: the M2-18 follow-ons all own `crates/spiral-agent/` — claim serially, one at a time (AGENTS §4.1).

## Slicing (owner-directed 2026-12-20, before dispatch)

M2-18/M2-22/M2-27/M2-28 have landed, so the gate, approvals
(parameter-bound, M2-28 summaries/budgets) and harness all
exist. The card bundles two transports; this dispatch covers
**Slice 1: the stdio MCP server behind the gate**. The
loopback Streamable HTTP transport (Host/Origin validation,
off by default) is deferred to a follow-on task ticketed
after Slice 1 lands (`depends_on: M2-21`). Do not
shallow-implement HTTP to claim it.

**Slice 1 (this dispatch):**

1. **rmcp server (pinned 3.x; verify licence/MSRV at pin
   time — 3.16.0 / rust 1.88 seen 2026-12-20) over stdio**,
   in `spiral-browser` (browser process) behind
   `AgentRuntime`'s gate. The server holds no enforcement
   state: every tool call goes through
   `EnforcementGate::authorize` with the registry kinds from
   `default_browser_tools` (navigate/snapshot/click/
   type_text/submit_form/send_message); no new tool kinds.
2. **Real tool effects** against a browser-process page
   session: navigate fetches through the confined network
   client and parses; snapshot returns the parsed page's
   text/structure; click/type_text/submit_form act on the
   stored page (documented selector subset); send_message
   is egress-class through the same gate. Session semantics
   and limits are documented, not stubbed.
3. **Consent flow that a client cannot self-approve:**
   gate Allow → execute; gate Ask → tool error carrying the
   plain-language summary (M2-28 `approval_context`) and a
   reference the *browser-process operator* must grant via
   the runtime API before the token can be consumed;
   gate Deny / unknown tool / schema violation → typed
   MCP tool errors, fail-closed, ledgered by digest.
   Approval consumption stays parameter-bound and
   single-use (M2-18 broker); expired/replayed tokens are
   typed errors. Ask budgets (M2-28) apply if configured.
4. **End-to-end tests** with a real MCP client over stdio
   (in-process transport or subprocess): navigate+snapshot
   happy path, mutating tool asks then executes after
   operator grant, client-presented token without operator
   grant executes nothing, unknown tool and schema-invalid
   calls fail closed, ledger entries digest-only.
5. **ADR 0021** (`docs/decisions/0021-mcp-server-slice1.md`):
   transport/tool/consent decisions and the deferred HTTP
   pricing. Number is **0021, not 0020**: ADR 0020 is
   claimed by the marketing-site draft in the
   `spiral-browser-pillar` worktree.

Kill gates (audit §8) apply: unledgered egress or silent
unauthorised execution in tests stops the slice claim.
Provenance (ADR-0009): every new `.rs` file carries the
origin notice.
