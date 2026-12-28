---
id: M3-104
title: Page WebSocket depth — subprotocols, binary types, backpressure
status: todo
branch:
agent:
depends_on:
  - M3-90
owns:
  - crates/spiral-vortex/
  - crates/spiral-network/
  - crates/spiral-browser/src/bin/spiral-renderer.rs
  - crates/spiral-browser/tests/page_fetch_connect.rs
  - tasks/M3-104-websocket-depth.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test page_fetch_connect"
  - "cargo test -p spiral-network --test websocket_client"
  - "just check"
---

# M3-104 — Page WebSocket depth

M3-90 shipped the minimal page `WebSocket` (dial, open,
text/byte-array send, message/open/error/close events)
and recorded its subset gaps by name in
`crates/spiral-vortex/src/builtins/fetch.rs`. This task
owns the depth items:

1. Subprotocol negotiation: send `Sec-WebSocket-Protocol`
   on the handshake, validate the server's selection
   against the requested list, expose it as `protocol`,
   and fail the connection when the server selects none
   of the requested protocols (today a non-empty protocol
   list fails by name without dialling).
2. Binary payload types beyond byte arrays: `Blob` and
   `ArrayBuffer`/typed-array send and receive once the
   engine has those surfaces, including `binaryType`.
3. `bufferedAmount` honesty under backpressure: track
   queued-but-unsent bytes against actual socket writes
   instead of counting enqueues, and drain continuously
   rather than only at pump points.
4. Close-code/reason fidelity on the wire: client close
   currently sends the standard 1000 frame regardless of
   the requested code/reason.

## Reachability

`main.rs --window` → page `new WebSocket()` in the
renderer → `connect_websocket` under the `Connect`
context through the broker in the browser → reader-task
events delivered back into the renderer, covered by
`page_fetch_connect.rs` through the user-driven window
path.

## Result

_Not started._
