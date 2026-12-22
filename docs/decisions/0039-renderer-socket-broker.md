# ADR 0039 — Renderer networking through a browser socket broker

- **Date:** 2026-12-22
- **Status:** Accepted (owner, 2026-12-22)
- **Task:** M3-34
- **Builds on:** ADR 0008 (hybrid isolation), ADR 0028 (Windows
  AppContainer supervisor), ADR 0034 (macOS deny-default
  Seatbelt), ADR 0037 (Linux applicator and confined renderer
  spawn)
- **Evidence:** `docs/research/2026-12-renderer-socket-broker.md`

## Context

Since M3-19 the per-site renderer fetches its own pages, so
ADR 0037 gave the renderer profile network access. On Windows
that is not enough: an AppContainer process cannot reach
`127.0.0.1` even with `internetClient` and
`privateNetworkClientServer`. The SYN reaches the listener and
WFP's `AppContainerLoopback` filter blocks it at
`ALE_AUTH_RECV_ACCEPT`, so the connect times out (PR #131,
`test-windows`). The only OS-supported way to lift that block is a
loopback exemption (`NetworkIsolationSetAppContainerConfig` /
`CheckNetIsolation`). That needs admin, covers every loopback
port, races between concurrent supervisors, and Microsoft calls it
a machine-local diagnostic setting. Chromium's Windows
network-service sandbox, which connects from inside its
AppContainer, hit the same failure and was reverted in M144 and
again in March 2026.

On macOS and Linux the renderer can connect today, so any rule
such as "a public page may not reach loopback or the LAN" could
only live inside the renderer, the process we assume an attacker
can compromise.

## Decision

1. **The browser dials; the renderer receives connected sockets.**
   For every renderer TCP connection the browser resolves the
   host, applies policy, connects, and hands over the connected
   socket: `SCM_RIGHTS` on Unix, `WSADuplicateSocketW` into the
   renderer's verified pid on Windows. TLS, HTTP, pooling and
   WebSockets stay in the renderer. No bytes are relayed.
2. **Renderers deny network access on every platform.** Seatbelt
   `(deny network*)`, Landlock TCP connect/bind deny plus seccomp
   `socket(AF_INET*)` deny, and AppContainer with no network
   capability. The two named IPC endpoints are the only
   exceptions.
3. **Connection policy lives in the browser and uses the
   browser's own data**: browser-side DNS and dialling (no
   rebinding window), the existing `EgressPolicy` on the resolved
   set, and binding to an in-flight browser-issued navigation.
   For non-navigation connects, Local Network Access address-space
   rules apply, with Chrome's split `local-network` /
   `loopback-network` permissions.
4. **A dedicated broker channel** per renderer, separate from the
   main IPC stream and authenticated by a per-spawn token. Sockets
   then never ride a stream read with `read_exact`, and connects
   never queue behind `Frame` payloads.
5. **`spiral-socket-handoff` is the second designated FFI crate**
   after `spiral-sandbox-winlaunch` (ADR 0028). It holds the
   Winsock duplication `unsafe` and wraps `rustix`'s safe
   `SCM_RIGHTS` API on Unix. Engine crates stay `unsafe`-free.

## Evidence

- **Windows** (GitHub-hosted `windows-latest`, runs 50820341543
  and 50820840852): through the real winlaunch, under both
  `--network-capability none` and `internet`, the child's own
  loopback connect is blocked by `AppContainerLoopback`. A
  parent-connected socket handed over with `WSADuplicateSocketW`
  round-trips, still works after firewall-rule changes that made
  WFP reauthorise the flow, and a fresh handoff after the change
  works too. WFP's audit attributes every decision on handed-over
  flows, reauthorizations included, to the parent that connected,
  permitted by `AppContainerLoopback`. Flow identity is fixed at
  creation.
- **macOS** (Darwin 27, `sandbox-exec`): under `(deny network*)`
  the sandboxed process's own `connect` gets `EPERM`, while a
  passed connected socket sends and receives. XNU checks sends
  only when a destination address is given.
- **Linux** (source): Landlock's network hooks are bind, connect
  and UDP sendmsg. A connected TCP socket received over
  `SCM_RIGHTS` is not re-checked.

## Consequences

- Loopback and LAN pages work on Windows with no exemption, no
  admin and no capability, and each spawn keeps its own
  AppContainer SID (ADR 0028).
- One network model on all platforms. Renderer compromise no
  longer means arbitrary network reach: a renderer can only use
  sockets the browser chose to open for it.
- The browser gains DNS, connect policy and a per-connection IPC
  round trip (sub-millisecond on a local channel; pooled
  connections pay it once). A browser broker bug now affects
  every platform, so the broker has its own policy test suite.
- Linux seccomp must keep `recvmsg`. macOS profiles allow two
  unix sockets instead of one.
- Handoff is acknowledged: the sender holds a duplicate of each
  socket until the receiver confirms taking it. On macOS, a socket
  whose only reference is in flight can be flushed by the kernel's
  unix-socket garbage collection when other descriptor-carrying
  unix sockets close concurrently. Measured in M3-34: 188–197 of
  200 sockets arrived dead under churn without the held reference,
  0 with it.
- `HelloMessage::PROTOCOL_VERSION` becomes 4.
- Local Network Access permissions are keyed by the site a renderer
  was spawned for. Because a cross-origin redirect keeps its
  renderer, such documents cannot use a permission until the browser
  swaps processes on cross-origin commits (M3-37).
- Renderers get `<profile>/renderer/`, not the profile directory
  (narrowing the M3-22 grant), so they can neither read history nor
  forge permissions.
- `rustix` becomes a direct dependency (already in `Cargo.lock`
  transitively). Adding it needs owner approval (AGENTS §6).
- Open until measured in M3-34: TLS and WebSockets over handed
  sockets, IPv6 loopback, long-idle connections, and the real
  `spiral-renderer` under the M3-25 deny-default profile and the
  Linux applicator.

## Alternatives rejected

- **Per-spawn or install-time loopback exemption:** admin, all
  ports, debug-only by Microsoft's own description. A stable SID
  to make it one-off would undo per-spawn isolation.
- **LPAC:** still needs the same exemption. It is a separate
  hardening question.
- **Byte relay over IPC:** two copies per byte, framing cost, and
  head-of-line blocking behind frames on the main channel. It
  remains a fallback only if a platform ever refuses handoff.
- **Windows-only fix:** leaves macOS/Linux enforcing network
  policy inside the renderer, so the platforms would have two
  different security models.
- **Full network service** (HTTP, cookies and HSTS in the
  browser): the Chromium end state, which would give URL-level
  egress ledgering. Much larger. This ADR does not preclude it:
  the `Connector` seam is where it would attach.
