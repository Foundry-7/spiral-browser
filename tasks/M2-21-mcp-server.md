---
id: M2-21
title: MCP server via rmcp behind the enforcement gate
status: done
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

## Result — Slice 1

**Outcome: Slice 1 shipped (rmcp stdio MCP server behind the
gate); loopback HTTP deferred to a follow-on task.** The
dispatched Ember run died during rmcp API research (an
external-directory permission rejection reading the crate
manifest via the file tool) before writing code; the
orchestrator completed Slice 1 manually in the same worktree
on the dispatched run's survey (rmcp 3.16.0 API verified
against the pinned sources via shell reads). Recorded per the
established manual-completion pattern.

What changed (all inside `owns:`):

- **New module `crates/spiral-browser/src/mcp.rs`** (ADR-0009
  header): `McpBridge` + manual `ServerHandler` impl over
  rmcp 3.16 (pinned; features `server`/`client`/
  `transport-io`/`transport-async-rw`, default-features off;
  Apache-2.0, MSRV 1.88 verified). `list_tools` projects the
  `AgentRuntime` registry (6 tools, kinds as hints). Every
  call goes through `EnforcementGate::authorize` — the server
  holds no enforcement state beyond pending approval
  references and the operator-release set.
- **`PageSession`**: real effects against a stored parsed
  page — navigate (confined client fetch + parse, non-2xx
  refused without replacing the page), snapshot (text
  outline, capped), click/type_text (DOM attribute mutation),
  submit_form (GET navigation / POST form-encoded through
  the confined client), send_message (egress-class POST to
  the current origin's `/api/messages`). Selector subset is
  documented (`tag`, `#id`, `.class`); production sessions
  confine egress by default.
- **Consent flow**: Allow executes (ledgered); Ask returns a
  tool error with the M2-28 plain-language summary and an
  opaque approval reference — execution additionally
  requires the browser-process operator grant
  (`McpBridge::operator_grant`); a client presenting the
  reference alone executes nothing (pinned by test).
  Released references consume their stored token once,
  parameter-bound (replay/pivot fail typed). Reference
  carrier: the reserved `__spiral_approval_ref` argument
  stripped before gate schema validation (the `_meta`
  carrier was removed in the fix round below — rmcp routes
  wire `_meta` to `RequestContext`, so handler code never
  sees client keys there). Unknown tools are a protocol
  `METHOD_NOT_FOUND` at the handler layer and a gate Deny
  underneath; schema violations and Deny are caller-visible
  tool errors.
- **ADR 0021** (`docs/decisions/0021-mcp-server-slice1.md`):
  transport/consent decisions, HTTP deferral pricing, index
  advanced (next free 0022; 0020 remains reserved by the
  pillar marketing draft).
- **Manifests**: workspace `rmcp` pin + `spiral-browser`
  dep edge; lockfile refreshed; no other deps.

Commands run (orchestrator completion, exact):

- `cargo test -p spiral-browser --lib mcp` — selector/snapshot
  unit tests pass (after fixing a Send-bound session lock and
  the re-authorise-mints-new-token flow bug the e2e test
  caught: released references now consume their stored token
  directly).
- `cargo test -p spiral-browser --test mcp_stdio` — the
  end-to-end test passes: real rmcp client+server over a
  duplex transport against a loopback HTTP fixture —
  list_tools (6), navigate+snapshot happy path, click Ask
  (summary + ref, nothing executed), ungranted presentation
  (still gated), operator grant + retry (executes once,
  marker verified on the stored page), unknown tool
  protocol error, schema-invalid Deny, send_message Ask,
  ledger digest-only + chain verifies (5 entries: 2
  record_allowed snapshots/navigate + 2 approved clicks +
  1 post-pivot snapshot; pivot and failed approved type_text
  ledger nothing — fix round).
- `cargo test -p spiral-agent -p spiral-browser` — green.
- `cargo deny check` — clean (rmcp Apache-2.0 tree).
- `just check` — ALL GREEN (see hand-in verification).

Left open (recorded): loopback Streamable HTTP transport
(follow-on task after this lands); live shell session
binding and `redirect_final_url` supply at the navigate seam
(ADR 0021); human-study pricing of the approval UX
(ADR 0018 follow-on).

### Fix round (cross-vendor review REQUEST CHANGES)

- **Tool pivot closed** (blocker 1): a released reference now
  checks the stored token's tool against the presenting call
  before consuming; a mismatch burns only the release flag
  (operator can re-grant), never executes, and ledgers
  nothing. Pinned by the e2e test (click approval presented
  for submit_form refused; form unsubmitted; correct retry
  then executes).
- **`_meta` carrier removed** (blocker 2): rmcp routes wire
  `_meta` into `RequestContext::meta`, so the handler never
  saw client keys there (probe-verified). Sole carrier is
  the reserved argument. ADR 0021 (above) corrected.
- **Ledger after effect** (blocker 3): gate gained
  `consume_approved` + `record_approved_execution` split
  (`execute_approved` keeps consume-then-ledger for existing
  callers/harness); the MCP approved path ledgers only after
  the effect runs. Pinned by test (approved type_text into a
  missing selector consumes but ledgers nothing).
- Nits: `operator_grant` now returns true whenever the
  reference is pending (idempotent re-grant after a pivot);
  pending approvals capped at 256 (fail-closed beyond);
  `destructive_hint` left unset rather than overclaimed.
  Known recorded nit, not fixed here: `Client::post` sets
  `application/octet-stream` (spiral-network surface, outside
  this task's owns) for form/JSON bodies.
