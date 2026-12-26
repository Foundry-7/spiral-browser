---
id: M3-48
title: Remove the access entries each confined Windows launch leaves behind
status: claimed
branch: task/M3-48
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on:
  - M3-35
owns:
  - crates/spiral-sandbox-winlaunch/
  - docs/decisions/0028-windows-confinement-helper.md
  - tasks/M3-48-winlaunch-grant-cleanup.md
accept:
  - "cargo test -p spiral-sandbox-winlaunch --test winlaunch_spawn"
  - "just check"
---

# M3-48 — Remove the access entries each confined Windows launch leaves behind

Found while reading the helper for M3-35. Every launch uses a new
AppContainer SID and adds an entry for it to each ancestor folder
and to the renderer binary. Nothing removes them (ADR 0028 records
that they persist). The profile is deleted, so the entries grant
nothing to anyone else, but they pile up. A Windows access list is
limited to 64 KB, roughly 1,300 of these entries. Past that, the
grant on the binary should fail and launches with it. **This limit
is reasoned from the format, not reproduced.**

## Goal

1. Reproduce: fill a test binary's access list and record what a
   confined launch does.
2. Remove this launch's entries when the child exits, and bound what
   a killed helper leaves behind.
3. Two helpers editing the same access list at once must not lose
   each other's entry (read, change and write are separate steps).

## Integration sketch

`RendererHost` → `spawn_confined` → `spiral-sandbox-winlaunch`
(`setup_appcontainer`, then the exit path in `run_inner`). The
boundary is the child's file access; removal may only touch entries
for the launch's own SID.

## Reachability

Every confined launch on Windows.

## Verification

- Repeated launches leave the access lists of the binary and the
  ancestors as they were.

## Result

_Not started._
