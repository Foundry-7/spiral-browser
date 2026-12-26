---
id: M3-05
title: WebDriver BiDi subset
status: done
branch: task/M3-05
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on:
  - M2-21
  - M3-01
  - M3-20
  - M3-27
owns:
  - crates/spiral-browser/
  - crates/spiral-agent/
  - docs/research/
  - docs/decisions/
  - tasks/M3-05-webdriver-bidi.md
accept:
  - "cargo test -p spiral-browser --test bidi_drives_shell"
  - "just check"
---

# M3-05 — WebDriver BiDi subset

WebDriver BiDi server subset (the M2-18 card's deferred packet): browse/navigate/snapshot/act commands reusing the MCP bridge's page-session primitives and gate posture behind the same enforcement (BiDi is a local automation surface, never an enforcement bypass). Exit: a named BiDi command subset drives the M3-01 shell in tests.

## Reachability

BiDi client → local BiDi server (`BidiServer::serve_loopback`
in `crates/spiral-browser/src/bidi.rs`, off by default,
loopback with the M3-20 per-launch client token) →
`McpBridge::call_tool_gated` (the same gate, per-call
page-derived trust and ledger as MCP) → the renderer-backed
page sessions as MCP (M3-27). `bidi_drives_shell.rs`
navigates, snapshots and clicks through BiDi over a real
WebSocket socket and shows the gate denying a mutating
command on an untrusted origin with nothing executed. Not
started by the shipped binary yet: binary/window start,
profile configuration and the operator approval prompt are
M3-88 (mirroring M3-61 for MCP); until then the
embedder-facing construction above is the reachability path.

## Result

Done (ADR 0048). What landed, all inside `owns:` except the
two new leftover task files noted below:

- **New `crates/spiral-browser/src/bidi.rs`**: `BidiServer`
  serving the named subset over loopback WebSocket
  (`session.status/new/end`, `browsingContext.getTree`,
  `browsingContext.navigate`, extension commands
  `browsingContext.snapshot`, `input.click`,
  `input.typeText`, `input.submitForm`). Off by default;
  non-loopback binds refused; per-launch 256-bit bearer
  token required before upgrade (constant-time, printed
  once to stderr like MCP HTTP); Host/Origin allowlists;
  server-side RFC 6455 framing (masked client frames,
  fragmentation, ping/pong, 1 MiB message cap, bounded
  handshake) reusing `spiral-network`'s accept-key helper.
  Standard commands outside the subset answer
  `unsupported operation`, unknown methods `unknown
  command`, wrong contexts `no such browsing context` —
  nothing outside the subset is faked. Deviations from
  the W3C text (single context, synchronous-complete
  navigation returning `navigation: null`, empty
  capabilities, no events, `approvalRef` retry carrier)
  are recorded in ADR 0048.
- **`mcp.rs` shared gated outcome**: `call_tool_inner`'s
  authorisation core extracted to
  `McpBridge::call_tool_gated` returning the
  transport-neutral `GatedCallOutcome`; MCP formats it
  byte-identically to before, BiDi formats it as
  success/error envelopes (Deny → `unknown error` carrying
  `denied by policy: …`; Ask → the approval JSON in the
  error message, retried with `approvalRef` only after a
  browser-process operator grant). `parse_bearer_token`
  widened to `pub(crate)` for reuse. No dependency changes.
- **`tests/bidi_drives_shell.rs`**: raw-socket BiDi client
  against loopback fixture origins A (enrolled) and B:
  401 (missing/wrong token), 403 (evil Host/Origin), 101
  upgrade, session lifecycle, navigate + snapshot on A,
  click Ask → operator grant → executed retry (renderer
  attribute verified), navigate to B then click/typeText/
  submitForm denied with nothing executed, named refusals
  (wrong context, unknown param, `wait: "none"`,
  `script.evaluate`, `input.performActions`, unknown
  method, malformed JSON), ledger digest-only with 4
  executions (2 navigations, snapshot, approved click) at
  the trusts actually used. 12 colocated unit tests in
  `bidi.rs` cover framing (masked/fragmented/ping-pong,
  unmasked refusal), handshake validation order and
  command classification.
- **Docs**: ADR 0048 + index row, CHANGELOG entry.
  `lib.rs` gains `pub mod bidi` and the `BidiServer`
  re-export (orphan audit green).

Commands run (exact, each as its own call):

- `bash scripts/doctor.sh` — healthy.
- `cargo test -p spiral-browser --lib bidi` — 12 passed.
- `cargo test -p spiral-browser --test mcp_stdio --test agent_trust_from_origin`
  — passed (1 + 3; the refactor's MCP regression check).
- `cargo test -p spiral-browser --test bidi_drives_shell`
  — 1 passed. (The first run caught a real bug — a
  malformed-JSON refusal being overwritten by dispatching
  the error envelope as a request — fixed in
  `handle_connection` and covered by the garbled-message
  step.)
- `cargo clippy -p spiral-browser --all-targets` — clean
  for the crate's targets (only the pre-existing workspace
  manifest warnings remain).
- `bash scripts/audit-orphan-exports.sh` — OK, 0 orphans
  (spiral-browser 127 symbols wired).
- `bash scripts/audit-doc-drift.sh` — OK, 0 findings.
- `just check` — ALL GREEN (fmt, clippy, workspace tests,
  build, both audits).

Left over, each with its task file created in this PR
(AGENTS §4.5; the files sit outside this task's `owns:`
list, so the runner's scope check may need the orchestrator
rescue used on M3-09):

- **M3-88** — start the BiDi server from the binary/window
  (profile configuration and the operator approval prompt,
  mirroring M3-61 for MCP).
- **M3-89** — BiDi depth: multiple contexts, navigation ids
  and events, gated `script.evaluate`, standard
  `input.performActions`.

Fix round (cross-vendor review blockers on PR #193):

- Renumbered the leftover BiDi follow-ons from M3-86/M3-87
  to M3-88/M3-89 everywhere they were still named: the
  comments in `bidi.rs`, ADR 0048, the CHANGELOG entry
  (always allowed), and the feature-map row in
  `docs/product-feature-map.md` (already in this PR's diff;
  the row names the renumbered tasks so the map stays
  true). No M3-86/M3-87 reference remains in the tree.
- `read_handshake_head` no longer uses the unbounded
  `read_until`: it reads via `fill_buf`/`consume` and
  checks `head.len() + line_len > MAX_HANDSHAKE_BYTES`
  before copying each chunk into `head`, so a
  newline-free stream fails closed as soon as the 16 KiB
  cap is exceeded instead of buffering until EOF or the
  handshake timeout. Two colocated tests cover it:
  `oversized_single_line_handshake_fails_closed_without_newline`
  (cap + 1 byte, no newline, client still connected) and
  `handshake_head_reads_through_the_blank_line` (a normal
  head still completes at the blank line without EOF).
  The colocated unit count above is now 14.

Commands run in the fix round (exact, each as its own
call):

- `cargo test -p spiral-browser --lib bidi` — 14 passed.
- `cargo test -p spiral-browser --test bidi_drives_shell`
  — 1 passed.
- `just check` — the first attempt stopped at the fmt
  step on the layout of the two new tests (formatting
  only); after reformatting, `just check` — ALL GREEN
  (fmt, clippy, workspace tests, build, both audits;
  audit-doc-drift 0 findings).

Fix round 2 (cross-vendor review blocker on PR #193):

- `read_handshake_head` no longer misclassifies a split
  line terminator as the blank line ending the head.
  Termination is now judged on the accumulated `head`
  after each chunk is appended — the head is complete
  only when it ends with `\r\n\r\n`, `\n\n` or `\n\r\n`
  (a line ending immediately followed by a blank line) —
  instead of testing the current chunk's slice alone for
  `\r\n`/`\n`. A chunk ending right before a header's
  `\r\n`, or between its `\r` and `\n`, therefore no
  longer truncates the head before later `Origin` /
  `Authorization` headers are read and validated (the
  allowlist-bypass and mid-header-truncation scenarios in
  the review), and a blank line split across chunks
  still terminates the head exactly when its second half
  arrives. The 16 KiB cap check before copying each
  chunk is unchanged.
- At the same site the review flagged, `handle_connection`
  now passes the handshake's `BufReader` straight to the
  frame loop (`WsServerConnection::with_buffered_reader`)
  instead of `buffered.into_inner()`, so any bytes already
  buffered past the head are kept rather than discarded;
  the duplex test helper was updated to the same
  constructor.
- Four new colocated tests feed the head through a
  deterministic `ChunkedReader` (one predetermined chunk
  per `poll_read`): `split_before_crlf_ahead_of_origin_still_reads_and_refuses_it`
  (403 on the evil origin, not a silent upgrade),
  `split_before_lf_ahead_of_origin_still_reads_and_refuses_it`,
  `split_between_cr_and_lf_ahead_of_authorization_still_reads_it`
  (token read, handshake validates) and
  `split_across_the_blank_line_still_terminates_there`.
  The colocated unit count is now 18.

Commands run in fix round 2 (exact, each as its own
call):

- `cargo fmt --all` — clean (formatting only).
- `cargo test -p spiral-browser --lib bidi` — 18 passed.
- `cargo test -p spiral-browser --test bidi_drives_shell`
  — 1 passed (accept command; re-run after the
  constructor tidy, still 1 passed).
- `just check` — ALL GREEN (fmt, clippy, workspace
  tests, build, both audits; audit-doc-drift 0
  findings).
