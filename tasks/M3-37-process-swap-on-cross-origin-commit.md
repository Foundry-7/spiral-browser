---
id: M3-37
title: Swap renderer process on a cross-origin redirect
status: todo
branch:
agent:
depends_on:
  - M3-34
owns:
  - crates/spiral-browser/src/renderer_host.rs
  - crates/spiral-browser/src/broker.rs
  - crates/spiral-browser/src/local_network.rs
  - crates/spiral-browser/src/bin/spiral-renderer.rs
  - crates/spiral-browser/tests/renderer_process_swap.rs
  - crates/spiral-core/src/lib.rs
  - tasks/M3-37-process-swap-on-cross-origin-commit.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test renderer_process_swap"
  - "just check"
---

# M3-37 — Swap renderer process on a cross-origin redirect

A renderer is chosen from the URL a navigation starts with. If the
server redirects to another origin, that origin's document runs in
the first site's process. This weakens site isolation, and M3-34
therefore refuses Local Network Access permissions there.

## Goal

1. A navigation whose redirect leaves the renderer's site commits in
   the destination site's renderer. The first renderer never receives
   the destination's response body.
2. The destination document can then use its own site's permissions.
3. An `http` → `https` upgrade on one host also ends in the `https`
   site's renderer.

## Integration sketch

`Navigate` → renderer follows same-site redirects only → reports the
cross-site target → browser checks it and issues a fresh `Navigate`
to that site's renderer. The redirect limit is counted in the
browser, across processes.

## Reachability

`main.rs --window` → `ShellApp::navigate_to` → `RendererHost`, on
any cross-origin redirect.

## Result

_Not started._
