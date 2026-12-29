---
id: M3-127
title: Subresource time budget should exclude permission-prompt waits
status: todo
branch:
agent:
depends_on:
  - M3-36
owns:
  - crates/spiral-browser/src/subresource.rs
  - crates/spiral-network/src/
  - tasks/M3-127-subresource-budget-permission-wait.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser subresource"
  - "just check"
---

# M3-127 — Subresource time budget and permission waits

Recorded by M3-36. The client's 10 s request timeout now excludes
time a broker connect spends waiting on an unanswered Local
Network Access prompt (`spiral_network::PermissionWait`), so a
page `fetch()` is not cut off while the user decides. The shared
subresource loader (`crates/spiral-browser/src/subresource.rs`)
wraps each stylesheet/image fetch in its own per-page time budget
(default 3 s, `SubresourceLimits::time_budget`) that still counts
the deciding time, so a subresource fetch waiting on a prompt is
refused at that budget first. That file was outside M3-36's
`owns:`.

## Goal

1. The loader's remaining-budget computation excludes time
   recorded by `spiral_network::PermissionWait` (the same record
   the client timeout reads), so a fetch waiting on the user is
   not refused for the user's deciding time; the byte and count
   limits are unchanged.
2. Hermetic proof: a loader fetch whose connect waits on a prompt
   past the (deliberately tiny) time budget succeeds once the
   prompt is answered, and still fails when no prompt is involved.
3. Optional hardening, only if the connector trait shape allows it
   without a process-wide record: per-request wait accounting, so
   overlapping prompts in one renderer cannot extend each other's
   request budgets (M3-36 documents the current process-wide
   record; over-counting only ever extends a request's life).

## Reachability

`SubresourceLoader::fetch_stylesheet`/`fetch_image` in the
renderer (`crates/spiral-browser/src/bin/spiral-renderer.rs`)
over the brokered client. Until this lands, a subresource fetch
waiting on a permission prompt is skipped at the loader's time
budget; page `fetch()` and WebSocket already wait (M3-36).

## Result

_Not started._
