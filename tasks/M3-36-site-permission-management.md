---
id: M3-36
title: View and change saved site permissions
status: claimed
branch: task/M3-36
agent: opencode/openrouter/mistralai/mistral-5-flash
depends_on:
  - M3-34
  - M3-51
owns:
  - crates/spiral-browser/src/local_network.rs
  - crates/spiral-browser/src/window.rs
  - crates/spiral-browser/src/main.rs
  - crates/spiral-browser/src/broker.rs
  - crates/spiral-network/src/lib.rs
  - tasks/M3-36-site-permission-management.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --lib local_network"
  - "just check"
---

# M3-36 — View and change saved site permissions

M3-34 saves Local Network Access answers in
`<profile>/local-network.txt`, but the only way to change one is to
edit or delete that file.

## Goal

1. The shell lists saved permissions and can reset or flip each one.
   A revoked permission applies to the next connect.
2. A fetch waiting on a permission prompt is not cut off by the
   client's 10 s request timeout: the time the user spends deciding
   does not count. WebSocket connects already wait.

## Integration sketch

Shell → `LocalNetworkAccess` (browser process, shared with every
renderer's broker) → saved file. Nothing here crosses to a renderer;
the file stays outside `<profile>/renderer/`.

## Reachability

`main.rs --window` → `ShellApp` → the permissions view. Goal 2 is
reachable once pages load subresources (M3-51).

## Result

_Not started._
