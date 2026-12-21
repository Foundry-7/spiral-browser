# Renderer networking through a browser socket broker

_Research note, 2026-12-22. Context: PR #131 (M3-08 follow-up).
The Windows AppContainer renderer cannot reach `127.0.0.1`: TCP
connects time out (never refused), which is the documented signature
of Windows Network Isolation's loopback block._

## Question

Can the browser process dial TCP connections on the renderer's
behalf and hand the **connected socket** to a sandboxed renderer,
on all three platforms, so that:

- renderer sandboxes can deny network access outright (no
  `socket()`/`connect()` from content processes);
- connection policy (address class, Local Network Access) is
  enforced in the browser, not in the process we assume may be
  compromised;
- loopback works on Windows without an admin-gated
  `CheckNetIsolation` exemption;
- the data path keeps today's performance (kernel socket in the
  renderer, TLS/HTTP/WebSockets unchanged, no byte relay)?

## Options rejected (from the earlier PR #131 analysis)

- **Per-spawn or install-time loopback exemption**
  (`NetworkIsolationSetAppContainerConfig` / `CheckNetIsolation`):
  admin-gated, covers every loopback port, Get-merge-Set races
  between supervisors, and Microsoft frames it as a diagnostic
  setting. A stable AppContainer SID to make it one-off would
  erase the per-spawn SID isolation of ADR 0028.
- **LPAC:** does not lift the loopback block (the same exemption is
  still needed); a separate hardening question.
- **Windows-only byte relay over the main IPC pipe:** two network
  security models (macOS/Linux would still dial from the renderer,
  so the loopback/LAN rule would only exist inside the renderer),
  and head-of-line blocking behind 16 MiB `Frame` messages on the
  checksummed pipe.

## Findings

### macOS — measured: handoff works under `(deny network*)`

Measured on Darwin 27.0.0 (this repo's dev Mac), Python 3 test
harness in the session scratchpad: an unsandboxed parent runs a
loopback echo server, connects to it, and passes the connected
socket over an inherited `socketpair` with `SCM_RIGHTS` to a child
running under `sandbox-exec`.

| Profile | Child's own `connect(127.0.0.1)` | Passed connected socket send+recv |
|---|---|---|
| `(allow default)(deny network*)` | `EPERM` | works (`echo:hello`) |
| `(allow default)(deny network-outbound)` | `EPERM` | works |

The kernel source agrees: in XNU `sendit` the MAC send check runs
only when a destination address is supplied (`to != NULL`), and
`soo_write`/`soo_read` make no MAC call; the receive check is
skipped for connected sockets
([uipc_syscalls.c](https://github.com/apple-oss-distributions/xnu/blob/main/bsd/kern/uipc_syscalls.c),
[sys_socket.c](https://github.com/apple-oss-distributions/xnu/blob/main/bsd/kern/sys_socket.c)).
Not yet measured: the M3-25 `(deny default)` renderer profile
itself (same network rules; the spike must repeat this with the
real `spiral-renderer`).

### Linux — confirmed from source: handoff is not re-checked

Landlock registers exactly three network hooks — `socket_bind`,
`socket_connect`, `socket_sendmsg` — and `sendmsg` returns early
for TCP unless it is a `MSG_FASTOPEN` send with an address
([net.c](https://raw.githubusercontent.com/torvalds/linux/master/security/landlock/net.c);
the [Landlock docs](https://docs.kernel.org/userspace-api/landlock.html)
state that a send on a previously connected socket is not
restricted). AF_UNIX sockets are outside the network rules; the
ABI 6 abstract-socket scope does not cover pathname sockets. So a
renderer can deny TCP connect (Landlock) and `socket`/`connect`
(seccomp) while still using a received socket. seccomp must keep
`recvmsg` allowed.

### Windows — documented, not yet measured

- **The loopback block is a connect/accept-time decision.** ALE
  authorises a flow once; "once an ALE flow has been permitted,
  all traffic that is part of the ALE flow is permitted", and a
  TCP ALE flow "has the same lifetime as a connected TCP socket"
  ([ALE reauthorization](https://learn.microsoft.com/en-us/windows/win32/fwp/ale-re-authorization),
  [ALE stateful filtering](https://github.com/MicrosoftDocs/win32/blob/docs/desktop-src/FWP/ale-stateful-filtering.md)).
  A socket the browser connected should therefore carry a
  permitted flow into the AppContainer.
- **Open risk: reauthorization.** Flows are reauthorised on an
  ALE-layer policy change (firewall filter added/removed), an
  arrival-interface change (weak-host only) or a pended
  connection completing. The docs do not say whether the reclassify
  uses the identity captured at flow creation (the browser) or the
  process now holding the socket (the AppContainer). If the
  latter, a firewall change could cut live loopback connections.
  **This is what the spike measures.**
- **Chromium's negative result is the wrong shape for us, and a
  warning.** Chromium's Windows network-service sandbox runs the
  network service in an AppContainer (`internetClient`,
  `privateNetworkClientServer`, `enterpriseAuthentication`; no
  loopback exemption in
  [sandbox_win.cc](https://chromium.googlesource.com/chromium/src/+/refs/heads/main/sandbox/policy/win/sandbox_win.cc))
  and that process connects itself. It hit the same localhost
  failure and the default-on rollout was reverted for M144 and
  again in March 2026
  ([466139402](https://issues.chromium.org/issues/466139402),
  [470421657](https://issues.chromium.org/issues/470421657)).
  So the browser must perform the `connect()`; only the finished
  socket may move.
- **`WSADuplicateSocketW` constraints**
  ([docs](https://learn.microsoft.com/en-us/windows/win32/api/winsock2/nf-winsock2-wsaduplicatesocketw),
  [shared sockets](https://learn.microsoft.com/en-us/windows/win32/winsock/shared-sockets-2)):
  the `WSAPROTOCOL_INFOW` is single-use and names the target
  process id; all descriptors share one socket's state and the
  socket lives until the last descriptor closes; event
  registration on one descriptor cancels the other's, so the
  browser must close its descriptor immediately and never register
  events on it; a target opening a `socket()`-created socket must
  pass `WSA_FLAG_OVERLAPPED` (needed by tokio/mio anyway); not
  usable on QOS sockets. Winsock has no access control on the
  operation.

### macOS — found in M3-34: in-flight sockets need a sender reference

Measured on Darwin 27 while building `spiral-socket-handoff`: if
the sender closes its descriptor right after `sendmsg`, so the
socket's only reference is the one in flight in the unix socket,
and any other unix socket carrying descriptors closes at the same
moment, the kernel's in-flight-descriptor garbage collection can
flush the TCP socket. The receiver then gets a socket that reads
EOF at once, and the data the peer already sent is lost. Rate:
about 1 test run in 16 under parallel load. A targeted test (8
concurrent tasks, 200 handoffs, a thread churning unix socket pairs
with descriptors in flight) loses 188–197 of 200 sockets without a
sender reference, and 0 of 200 with one (also 0 across 36 parallel
suite runs, 7,200 handoffs).

**Rule:** the sender keeps its own duplicate of every socket until
the receiver acknowledges taking it. `spiral-socket-handoff` does
this inside the channel (ack frames, at most 64 unacknowledged), so
callers may still drop their descriptor immediately. The same
discipline applies on Windows for uniformity.

## Design constraints the research adds

1. **Separate fd channel on Unix.** Ancillary data on a stream
   socket read with plain `read()` is discarded and excess fds are
   closed ([unix(7)](https://man7.org/linux/man-pages/man7/unix.7.html)).
   The framed IPC stream reads with `read_exact`, so sockets must
   travel on a dedicated unix socket read only with `recvmsg`, with
   `MSG_CTRUNC` treated as a protocol error.
2. **No new `unsafe` in engine crates.** Unix: `rustix` (`net`
   feature) has a safe `sendmsg`/`recvmsg` with
   `SendAncillaryMessage::ScmRights(&[BorrowedFd])` and received
   fds as `OwnedFd`
   ([docs](https://docs.rs/rustix/latest/rustix/net/fn.sendmsg.html));
   rustix 1.1.6 is already in `Cargo.lock` transitively, but a
   direct dependency needs owner approval. Windows: Winsock FFI
   goes in a designated FFI crate, as `spiral-sandbox-winlaunch`
   does for Win32 (ADR 0028).
3. **Connect errors must round-trip faithfully** (refused, timed
   out, unreachable, policy-denied) so error pages and retries do
   not regress; the multi-address dial (`dial_any`) and DNS move
   into the browser, with a per-renderer cache.
4. **Policy follows Local Network Access**, not invented rules:
   Chrome shipped the permission prompt in 142 and split it into
   `local-network` and `loopback-network` in 145, WebSockets
   included ([Chrome blog](https://developer.chrome.com/blog/local-network-access)).

## Spike (Windows)

_Retired in M3-34 slice 1: the spike code and workflow are deleted
(reproducible from commit `c3f2840`); its production successor is
`crates/spiral-socket-handoff/tests/confined_handoff.rs`._

`spikes/winsock-handoff/` plus
`.github/workflows/spike-winsock-handoff.yml` on branch
`task/M3-08-handoff-spike`, run on a GitHub-hosted
`windows-latest` runner. A medium-integrity parent runs a loopback
echo server and launches the child through the real
`spiral-sandbox-winlaunch` (AppContainer mode, per-spawn SID), for
both `--network-capability none` and `internet`. Phases:

1. control — the child's own connect to the loopback listener;
2. handoff — parent connects, `WSADuplicateSocketW` to the child,
   closes its descriptor; child rebuilds it with
   `WSASocketW(FROM_PROTOCOL_INFO, WSA_FLAG_OVERLAPPED)` and does a
   tokio round trip;
3. reauthorization — parent adds firewall rules (outbound and
   inbound allow, loopback-scoped), child round-trips again on the
   same socket;
4. post-change handoff — a fresh connection handed over after the
   policy change;
5. audit — Filtering Platform Connection audit events (5156/5157)
   for the listener port, to see which application identity WFP
   recorded for each decision.

### Results — PASS (handoff works, including across reauthorization)

Runs [50820341543](https://github.com/Foundry-7/spiral-browser/actions/runs/50820341543)
and [50820840852](https://github.com/Foundry-7/spiral-browser/actions/runs/50820840852)
(GitHub-hosted `windows-latest`, 2026-12-21; the second run
launches the child from a renamed copy, `winsock-handoff-child.exe`,
so WFP audit events distinguish it from the parent,
`winsock-handoff-spike.exe`). Identical outcome for
`--network-capability none` and `internet`:

| Phase | Outcome |
|---|---|
| 1 control: child's own loopback connect | timed out after 5s (isolation, as on PR #131) |
| 2 handoff: parent-connected socket, tokio round trip | OK |
| 3 same socket after loopback-scoped allow rules added | OK |
| 4 fresh handoff after the policy change | OK |
| 5 after block rules (info) | OK — Windows Firewall rules do not filter loopback |

WFP audit (events 5156 permit / 5157 block; filter ids resolved
with `netsh wfp show filters`):

- **Control.** `winsock-handoff-child.exe` connect is permitted at
  `ALE_AUTH_CONNECT` (filter 77813, `AppContainerLoopback`
  PERMIT), then the accept is **blocked** at `ALE_AUTH_RECV_ACCEPT`
  by filter 77819 (`AppContainerLoopback` BLOCK), with SYN retries
  at +1s and +3s — the exact mechanism behind the PR #131 timeout.
- **Handed-over flows.** Every decision, including the
  **reauthorizations** WFP ran on the first packet after each
  firewall change (e.g. 14:21:33.986, 14:21:36.298, 14:21:36.701,
  each triggered by a send from the AppContainer child), is
  attributed to `winsock-handoff-spike.exe` — the parent that
  connected — and permitted by filter 77807
  (`AppContainerLoopback` PERMIT, `ALE_AUTH_RECV_ACCEPT`).

**Conclusion.** Reauthorization classifies a flow with the identity
captured when it was created, not the process now holding the
socket. A browser-connected socket handed to an AppContainer
renderer keeps loopback access across policy changes, with no
exemption, no admin and no network capability in the renderer
(`none` behaves like `internet`). The remaining Windows risk from
this note is closed.

**Not covered by the spike** (to carry into the implementation's
tests): TLS and WebSockets over a handed-over socket, IPv6
loopback, long idle connections, the real `spiral-renderer` (the
child here is a minimal tokio program), and the same measurement
under the macOS M3-25 `(deny default)` profile and the Linux
applicator.
