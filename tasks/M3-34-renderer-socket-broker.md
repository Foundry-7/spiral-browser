---
id: M3-34
title: Renderer networking through a browser socket broker
status: done
branch: task/M3-34-lna
agent: claude-code/claude-opus-5.5
depends_on:
  - M3-08
owns:
  - crates/spiral-socket-handoff/
  - crates/spiral-network/Cargo.toml
  - crates/spiral-network/src/lib.rs
  - crates/spiral-network/src/connector.rs
  - crates/spiral-network/src/websocket.rs
  - crates/spiral-network/tests/
  - crates/spiral-net/src/egress_policy.rs
  - crates/spiral-core/src/lib.rs
  - crates/spiral-ipc/
  - crates/spiral-browser/src/renderer_host.rs
  - crates/spiral-browser/src/broker.rs
  - crates/spiral-browser/src/lib.rs
  - crates/spiral-browser/src/local_network.rs
  - crates/spiral-browser/src/window.rs
  - crates/spiral-browser/src/bin/spiral-renderer.rs
  - crates/spiral-browser/src/bin/spiral-confined-probe.rs
  - crates/spiral-browser/tests/renderer_host_confined.rs
  - crates/spiral-browser/tests/renderer_broker.rs
  - crates/spiral-browser/Cargo.toml
  - crates/spiral-sandbox/
  - crates/spiral-sandbox-winlaunch/
  - Cargo.toml
  - spikes/winsock-handoff/
  - .github/workflows/spike-winsock-handoff.yml
  - docs/decisions/
  - docs/research/
  - tasks/M3-34-renderer-socket-broker.md
accept:
  - "cargo test -p spiral-socket-handoff"
  - "cargo test -p spiral-browser --test renderer_broker"
  - "cargo test -p spiral-browser --test renderer_host_confined"
  - "cargo test -p spiral-browser --lib local_network"
  - "cargo test -p spiral-sandbox --test confined_renderer"
  - "just check"
---

# M3-34 — Renderer networking through a browser socket broker

Renderers stop opening sockets. The browser process resolves,
applies connection policy and dials every renderer TCP connection,
then hands the **connected socket** to the renderer, which keeps
TLS, HTTP, pooling and WebSockets exactly as today. Renderer
sandboxes then deny network access on all three platforms.

Why: on Windows the AppContainer renderer cannot reach
`127.0.0.1` (Network Isolation's `AppContainerLoopback` block —
the PR #131 `test-windows` failure). A loopback exemption is
admin-gated, all-ports and debug-only; LPAC does not help. The
research in `docs/research/2026-12-renderer-socket-broker.md`
measured that a browser-connected socket handed to an
AppContainer process keeps loopback access, including across WFP
reauthorization (WFP attributes the flow to the process that
connected), that macOS Seatbelt does not police a passed
connected socket under `(deny network*)`, and (from source) that
Linux Landlock/seccomp do not re-check one. Decision: ADR 0039.

## Goal

1. Loopback and LAN pages load on Windows under AppContainer with
   no exemption, no admin, and no network capability.
2. One network security model on every platform: no renderer can
   `connect()`; the browser decides every connection.
3. No regression in what works today on macOS/Linux (HTTP/1.1,
   HTTPS, redirects, pooling, WebSockets) and no per-byte cost
   (no relay).

## Design

**Handoff primitive** — new crate `spiral-socket-handoff`
(ADR 0039 designates it as the second FFI holder after
`spiral-sandbox-winlaunch`, ADR 0028; `unsafe` stays out of the
engine crates):

- Unix: `SCM_RIGHTS` over a **dedicated** unix stream, via
  `rustix` (`net` feature; safe API, `OwnedFd` out). Received with
  `recvmsg` only, `MSG_CMSG_CLOEXEC`, and `MSG_CTRUNC` is a
  protocol error. (Plain `read()` on a stream carrying
  `SCM_RIGHTS` silently discards the fds — the reason for a
  separate channel.) `rustix` is already in `Cargo.lock`
  transitively; the direct dependency needs owner approval
  (AGENTS §6) before Slice 1 starts.
- Windows: `WSADuplicateSocketW` into the renderer's **verified**
  pid (from winlaunch's ready file, never a pid the renderer
  claims); the renderer rebuilds it with
  `WSASocketW(FROM_PROTOCOL_INFO, …, WSA_FLAG_OVERLAPPED)`. The
  browser closes its descriptor immediately and never registers
  events on it (shared-socket semantics). The 628-byte
  `WSAPROTOCOL_INFOW` travels as data over the broker channel.

**Connector seam** — `spiral-network` gains a `Connector` trait
(host, port, purpose → connected `TcpStream` or typed
`ConnectError`). `DirectConnector` is today's resolve → egress
check → `dial_any` code moved, used by the browser's broker and by
tests; `BrokeredConnector` (renderer) asks the broker. `Client`'s
two dial sites (HTTP hop and WebSocket) go through the seam; TLS
and hyper stay in the renderer. Connect errors keep their kind
(refused, timed out, unreachable, DNS failure, policy-denied) so
error pages and retries do not regress.

**Broker channel** — a second per-renderer endpoint (unix socket /
named pipe beside the main IPC endpoint, granted the same way:
Seatbelt/Landlock socket rule, winlaunch pipe-handle grant),
authenticated by a per-spawn token passed on the renderer's argv.
Messages in `spiral-core` (`BrokerRequest::Connect { id, host,
port, purpose }`, `BrokerReply::{Connected { id, peer, handoff },
Failed { id, kind }}`); `HelloMessage::PROTOCOL_VERSION` 3 → 4
because the renderer's spawn contract changes. Separate from the
main channel so a renderer mid-navigation (not reading the main
channel) can still dial, and so connect replies never queue behind
`Frame` payloads.

**Browser policy** (`spiral-browser::broker`), enforced on the
browser's own data, never on renderer claims:

- DNS resolves in the browser; the browser dials the address it
  checked, so rebinding has no window. The resolved set is
  egress-checked as a whole (existing `EgressPolicy`, including
  IPv4-embedded IPv6 forms).
- `purpose: Navigation { navigation_id }` is honoured only while
  the browser has that navigation in flight for the renderer's
  tab, for at most 1 + the client's 5 redirect hops. Any address
  space is allowed: a top-level navigation is user/browser
  initiated, and a renderer that abuses the window gains nothing
  it could not already get via `RequestNavigate`. This is today's
  only reachable purpose (there is no subresource loader yet).
- `purpose: Subresource | WebSocket { initiator }`: the
  initiator's address space is the one the **browser** dialled
  for the committed document; a request to a more private space
  (public → private → loopback) is refused with
  `ConnectError::LocalNetworkAccess` unless the origin holds the
  matching permission (`local-network` / `loopback-network`, the
  split Chrome shipped in 145). Permission store and prompt are
  Slice 4.
- Limits per renderer: 64 in-flight connects, connect timeout =
  the client's `REQUEST_TIMEOUT`, requests dropped with the
  renderer. Every decision logged (tab, host, port, address
  space, verdict — never payload).

**Sandboxes** — renderer profile becomes `NetworkAccess::Deny` on
all platforms: Seatbelt `(deny network*)` plus the two named unix
sockets; Linux Landlock TCP connect/bind denied, seccomp denies
`socket(AF_INET|AF_INET6)` and keeps `recvmsg`; Windows
`--network-capability none` (the PR #131
`privateNetworkClientServer` grant is removed).

## Slices (follow-up branches, AGENTS §4)

1. **`task/M3-34-handoff`** — `spiral-socket-handoff` (Unix +
   Windows) and the `Connector` seam with `DirectConnector`
   (behaviour unchanged). Tests on each CI OS: handoff round trip,
   TLS and IPv6 loopback over a handed-over socket, plus the
   spike's Windows AppContainer + reauthorization case ported to a
   test that spawns through winlaunch. Deletes `spikes/winsock-
   handoff/` and its workflow (the decided outcome is now in a
   production crate).
2. **`task/M3-34-broker`** — broker channel, protocol v4,
   `ConnectBroker` in `RendererHost`, `BrokeredConnector` in
   `spiral-renderer`, navigation binding, egress, limits, logging.
   Exit: `renderer_host_confined` loads its page through the
   broker on all three platforms, and `test-windows` runs
   `window::tests::navigate_to_loopback_records_title_and_history`
   green under AppContainer.
3. **`task/M3-34-deny`** — renderer profiles deny network on all
   platforms; the probe's own `TCP_CONNECT` becomes `ERR` while
   the page still loads via the broker (proof the broker is the
   only path); macOS `(deny default)` handoff measured in
   `confined_renderer`.
4. **`task/M3-34-lna`** — Local Network Access: address-space
   classification of the committed document, `local-network` /
   `loopback-network` per-origin permission store (persisted per
   profile, in-memory for ephemeral), shell prompt, WebSocket
   purpose. Policy is unit-tested here; it becomes user-reachable
   when a subresource loader or page script exists (M3-24).

Each slice ends in reachable behaviour and stays under ~800
counted lines. The M3-08 `owns:` paths overlap, so the slices are
**stacked on `task/M3-08`**: the owner chose (2026-12-22) to hold
PR #131 until the broker turns `test-windows` green rather than
merge it red, so M3-34 is the fix for #131's failure, not a
follow-up ticket. Each slice branch is based on the previous one.

## Integration sketch

Shell navigate → `RendererHost::ensure_renderer` →
`spawn_confined(renderer profile, network Deny, main + broker
endpoints)` → confined `spiral-renderer` → `Navigate` →
`Client::get` → `BrokeredConnector::connect(host, port,
Navigation{id})` → **broker channel (trust boundary: renderer →
browser)** → `ConnectBroker` checks the token, the in-flight
navigation, DNS (browser), `EgressPolicy` (resolved set) and
limits → `DirectConnector` dials → `spiral-socket-handoff` sends
the connected socket (fd / `WSAPROTOCOL_INFOW` for the verified
pid) → renderer adopts it → TLS + hyper in the renderer as today.
Policy it must go through: ADR 0039 broker rules + existing
`EgressPolicy`; the OS sandbox denies any other path.

## Reachability

As the integration sketch, from the `spiral-browser` binary's
shell navigate. `renderer_broker.rs` drives `RendererHost` to load
loopback and LAN-class pages through the broker and proves the
refusals (unknown navigation id, bad token, exhausted redirect
budget, egress-denied set, in-flight cap). Subresource/WebSocket
purposes are unreachable until M3-24 wires page script and
subresource loading.

## Result

### Slice 1 — `task/M3-34-handoff` (in progress)

Owner approvals recorded: `rustix` direct dependency approved
2026-12-22 (AGENTS §6); PR #131 held, slices stacked (above).

- New crate `spiral-socket-handoff`: framed `HandoffChannel`
  (5-byte header, 64 KiB payload cap, socket flag). Unix:
  `SCM_RIGHTS` via `rustix` (`recvmsg` only, close-on-exec,
  `MSG_CTRUNC` refused, received descriptor must be a TCP/IP
  stream socket, unclaimed-descriptor cap). Windows:
  `WSADuplicateSocketW` into a caller-supplied (verified) pid,
  `WSASocketW(FROM_PROTOCOL_INFO, OVERLAPPED|NO_HANDLE_INHERIT)`,
  TCP-only protocol-info check, Winsock started on demand;
  `unsafe` confined to `src/windows.rs` (ADR 0039).
- **Race found and fixed (macOS):** with the sender's descriptor
  closed immediately, an in-flight socket can be flushed by the
  kernel's unix-socket GC when other descriptor-carrying unix
  sockets close concurrently (receiver reads EOF at once; ~1 run
  in 16 under load). The channel now holds a duplicate of every
  sent socket until the receiver's automatic ack (`FLAG_ACK`
  frames, `MAX_UNACKED` = 64, `unacknowledged()`), on both
  platforms. Regression test
  `handoffs_survive_concurrent_unix_socket_churn`: 188–197 of 200
  sockets dead with the hold disabled, 0 with it; 36 parallel
  suite runs (7,200 handoffs) clean. Recorded in the research
  note and ADR 0039.
- `spiral-sandbox`: `spawn_confined_child` / `ConfinedChild`
  report the confined program's pid (winlaunch's `OK <pid>` on
  Windows, the in-place exec pid on macOS/Linux);
  `spawn_confined` is unchanged for existing callers.
- `spiral-network`: `connector` module — `Connector` trait,
  `ConnectRequest`/`ConnectPurpose`, typed `ConnectError`
  (`Dns`/`Denied`/`Refused`/`TimedOut`/`Unreachable`/`Other`),
  `DirectConnector` (resolve → egress-check the whole set →
  dial first). `Client::set_connector`: with one installed the
  HTTP hop and WebSocket dial take their stream from it (no local
  resolution); without one, behaviour is unchanged (existing
  suites green). The WebSocket test server moved into
  `tests/common` for reuse.
- Spike retired: `spikes/winsock-handoff/` and its workflow are
  deleted; `tests/confined_handoff.rs` is the production
  successor (spawns through `spawn_confined_child` with the
  network-denied renderer preset on every platform).

Commands run (macOS, Darwin 27):

- `cargo test -p spiral-socket-handoff` — 4 unit + 10 handoff +
  2 confined (deny-default Seatbelt: child's own connect refused,
  handed-over socket round-trips) passed.
- `cargo test -p spiral-network` — all suites passed, including
  the new `connector_client` (HTTP and WebSocket over brokered
  sockets, pooled reuse without re-dial, refusal surfacing,
  error classification).
- `just check` — all green (macOS).
- CI on PR #132: `check`, `deny`, `test-linux` green.
  `test-windows` fails only on the known #131 loopback test
  (`window::tests::navigate_to_loopback_records_title_and_history`;
  slice 2 is its fix). Because `cargo test --workspace` stops at
  that crate before reaching the new ones, a temporary
  `windows-latest` workflow (run 50830483518, removed afterwards)
  ran `cargo test --no-fail-fast -p spiral-socket-handoff
  -p spiral-network -p spiral-sandbox`. All passed, including
  `confined_handoff` under winlaunch's AppContainer (no
  capabilities): the child's own loopback connect failed
  (`DIRECT:ERR`) and the handed-over socket round-tripped
  (`HANDOFF:OK:echo:ping`).

Reachability (slice 1): the seam and handoff crate are exercised
by tests only; the binary path is wired by slice 2 of this task
(`task/M3-34-broker`).

### Slice 2 — `task/M3-34-broker` (in progress)

- `spiral-core`: `BrokerRequest` (`Hello { token }`, `Connect { id,
  tab_id, host, port, purpose }`), `BrokerReply`, `BrokerFailure`,
  `BrokerPurpose`; `HelloMessage::PROTOCOL_VERSION` 3 → 4.
  `spiral-ipc::broker`: strict postcard codec for them.
- `spiral-sandbox`: `ipc_socket`/`ipc_pipe_handle` become
  `ipc_sockets`/`ipc_pipe_handles` (Seatbelt rule, Landlock rule,
  linuxlaunch `--ipc-socket` and winlaunch `--grant-pipe-handle`
  all repeatable), so the broker endpoint is granted like the main
  one.
- `spiral-browser::broker`: `serve_broker` (token check, then each
  `Connect` under policy: `Navigation` only within a
  `NavigationGrants` window — one grant per `Navigate`/`Reload`
  sent, each with `NAVIGATION_CONNECT_BUDGET` = 8 connects,
  completed per `NavigateComplete`, revoked on tab close;
  `WebSocket` and `Subresource`
  refused until slice 4; DNS + egress via
  `DirectConnector` in the browser; one request in flight; every
  verdict logged), `BrokerClient`/`BrokeredConnector` for the
  renderer, `BrokerOnlyResolver`.
- `RendererHost`: per spawn a broker endpoint (unix socket /
  first-instance named pipe with `WRITE_DAC`), a CSPRNG token on
  argv, `spawn_confined_child` for the verified pid, a broker task
  aborted on teardown; `set_broker_egress_policy`.
- `spiral-renderer`: `--broker`/`--broker-token`; connects the
  channel after the handshake; every tab session's client dials
  only through `BrokeredConnector` and never resolves.
- Deviation from the sketch: grants are keyed by tab (per
  renderer) rather than by a navigation id, so `Navigate` needs no
  wire change; the renderer cannot widen a grant either way.
  Queued navigations each keep their own budget (the need was
  found by `renderer_host_spawn`'s back-to-back reloads).
- `connector.rs`: the egress denial no longer repeats its
  "egress denied:" prefix.

Commands run (macOS): `cargo test -p spiral-browser --test
renderer_broker` — 6 passed: brokered connect within a
navigation; other-tab, no-grant and after-completion refusals;
budget; WebSocket refusal; egress-denied set; wrong token; and,
end to end, the real renderer's fetch refused by the browser's
confined egress with zero server connections.
`renderer_host_spawn`, `renderer_host_confined` and the
`spiral-browser` lib suite (86) pass over the broker.

Reachability (slice 2): the `spiral-browser` binary's shell
navigate → `RendererHost` → confined `spiral-renderer` → broker
→ handed-over socket; every renderer fetch now takes this path.

CI on PR #133 (run 50914340003): on `test-windows`, the #131 target
`window::tests::navigate_to_loopback_records_title_and_history`
**passes** under AppContainer through the broker, as do all 6
`renderer_broker` tests (including the end-to-end case). The
remaining Windows failure is `renderer_host_confined`: its probe
dials loopback directly and asserts `TCP_CONNECT:OK`, which
AppContainer blocks. The connect hangs past the host's 5 s
handshake kill, so no report is written. The test never ran on
Windows before: `cargo test` stopped at the lib failure first.
Asserting a direct renderer connect is exactly what slice 3
inverts (deny network; the probe's own connect must be `ERR` while
the page loads via the broker), so the fix lands there. Linux
failed only on a counting race in the new budget test, now fixed.

### Slice 3 — `task/M3-34-deny` (in progress)

- `RendererHost`'s renderer profile is `NetworkAccess::Deny` on
  every platform: Seatbelt `(deny network*)` with the main and
  broker unix-socket exceptions; Landlock TCP connect/bind
  handled plus seccomp refusing `socket(AF_INET|AF_INET6)`;
  AppContainer with no network capability (the internet/private-
  network capabilities stay available to profiles that allow
  network, but the renderer no longer asks for them). The macOS
  resolver-file reads are gone: the renderer never resolves.
- `spiral-confined-probe` rewrites its report after every probe
  and bounds its own TCP connect (1.5 s), so a slow AppContainer
  refusal can no longer outlast the host's handshake kill and
  lose the evidence.
- `renderer_host_confined` now asserts `TCP_CONNECT:ERR` from the
  probe while phase 1's real renderer loads its page under the
  same profile through the broker: the broker is the only path.
  (The handed-over socket under the macOS deny-default profile was
  measured in slice 1's `confined_handoff`.)

Commands run (macOS): `renderer_host_confined`,
`renderer_host_spawn`, `renderer_broker` and the `spiral-browser`
lib suite pass with network denied.

- **Pre-existing Windows bug found and fixed (M3-08):** renderer
  scratch directories on Windows were named process-wide
  (`spiral-renderer-scratch-<pid>-<counter>`, with a counter that
  restarts per host). Parallel shells in one process shared a
  directory, and one host's teardown deleted another's live
  scratch: `CreateProcessAsUserW: The directory name is invalid`,
  measured with a temporary diagnosis workflow (runs 50939049590
  and 50939863813, since removed). Scratch now lives under the
  per-host runtime directory on every platform, as it already did
  on Unix. It had never surfaced because `test-windows` stopped at
  #131's lib failure before reaching the shell suites.
- **CI on PR #134 (run 50941115345): every job green, including
  `test-windows`.** That covers the whole workspace on Windows
  with the renderer under AppContainer and no network capability.
- Residual: the diagnosis workflow's first parallel run of
  `shell_security_policy` on a fresh runner hit that test's own
  20 s settle deadline (first AppContainer spawns are slow,
  ADR 0028). The next 3 parallel runs and the CI run passed. The
  test is outside this task's `owns:`; owned by M3-35.

### Slice 4 — `task/M3-34-lna`

`owns:` gained `window.rs` (the planned shell prompt lives there)
and the new `local_network.rs`. PR #110 (parked) also edits
`window.rs`.

- **Policy (`spiral-browser::local_network`).** Public, local and
  loopback address spaces; a document needs `local-network` or
  `loopback-network` for a space more private than its own.
  Multicast, unspecified and documentation addresses are refused.
  A mixed DNS answer needs the permission for every space in it.
- **Browser data only.** Permissions belong to the site the browser
  spawned the renderer for, not to a URL the renderer reports. The
  document's space is the least private address dialled for that
  renderer's navigations, so rebinding cannot promote a page. A
  renderer that followed a cross-origin redirect can neither use nor
  request a permission, and only `https` sites can hold one.
- **Broker.** WebSocket and subresource connects now run through the
  policy. While the user decides, the renderer is told to ask again,
  so a waiting prompt never blocks other connects.
- **Prompt.** A strip across the top of the page: Y allows, N
  blocks (both remembered), Esc refuses until restart. Keys count
  only after it has been visible for 750 ms, never from a held key,
  and never while typing in the URL bar or find. Navigating away
  withdraws the question.
- **Storage.** `local-network.txt` in the profile; memory only for
  ephemeral profiles. A malformed file is ignored whole.
- **Found and fixed: renderers could read and write the whole
  profile directory**, history included, and could have forged
  permissions there. The shell now gives them `<profile>/renderer/`
  and moves an existing `hsts.txt` into it.
- **Found and fixed (slice 2): one timed-out connect broke every
  later one.** The client's 10 s deadline could drop a broker request
  half way, and each following request then read the previous reply.
  Exchanges now run to completion in their own task. The new test
  `an_abandoned_connect_does_not_disturb_the_next` failed with "reply
  out of step" before the fix.
- **Deviation:** one request in flight per renderer, not the planned
  64. Connects are short and prompts do not hold the channel.
- **Reachability:** the prompt, storage and navigation tracking run
  in the shell today. The WebSocket and subresource purposes stay
  unreachable from a page until M3-24.

Leftovers: permission management and fetches that outlive a prompt
(M3-36); permissions after a cross-origin redirect (M3-37). Seen on
the way, not part of this task: all page text is drawn from a
transposed font table (M3-38).
