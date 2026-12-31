---
id: M4-38
title: Profiles, settings store and private windows
status: todo
branch:
agent:
depends_on:
  - M3-02
  - M3-56
  - M2-09
owns:
  - crates/spiral-browser/src/settings.rs
  - crates/spiral-browser/src/shell.rs
  - crates/spiral-browser/src/window.rs
  - crates/spiral-storage/
  - crates/spiral-browser/tests/profiles.rs
  - tasks/M4-38-profiles-settings-private-windows.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test profiles"
  - "just check"
---

# M4-38 — Profiles, settings store and private windows

## Goal

1. Named persistent profiles beside the existing ephemeral mode, each with its own history, cookies, storage partitions, settings, downloads directory and window state; a typed settings store with defaults, reset and export.
2. Private windows over ephemeral storage profiles: no history/bookmark writes, no persistent cache/storage, no password-save prompts, and closing the last private window destroys records; crash recovery must not resurrect private data.
3. Settings UI surfaces needed by later M4 features (theme, search engine, homepage, downloads dir, privacy toggles, agent settings link) and profile switching that never leaks data between profiles; prove both directions in `profiles.rs`.
4. Migrate existing single-profile settings data safely; corrupted/missing profile state falls back with an explicit error, never silently mixing origins.

## Integration sketch

Browser process owns profile storage/paths and partitions cookie/storage/history per profile; renderer receives only selected-profile storage keys via the broker. Private profile ids are ephemeral and never persisted; any new IPC profile field bumps `PROTOCOL_VERSION` and is validated browser-side.

## Reachability

`main.rs --window` → profile/settings store → window/shell UI → per-site renderer requests with profile-scoped storage/cookies. Prove with `profiles` tests for isolation, restart restore and private-window destruction.

## Result

_Not started._
