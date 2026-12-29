---
id: M3-120
title: Auto-update apply paths for Windows and Linux
status: todo
branch:
agent:
depends_on:
  - M3-31
owns:
  - crates/spiral-browser/src/update/
  - crates/spiral-browser/src/lib.rs
  - crates/spiral-browser/src/main.rs
  - crates/spiral-browser/Cargo.toml
  - crates/spiral-browser/tests/auto_update.rs
  - tasks/M3-120-windows-linux-update-apply.md
accept:
  - "cargo test -p spiral-browser --test auto_update"
  - "just check"
---

# M3-120 — Windows/Linux update apply paths

M3-31 (ADR 0051) shipped the verified manifest, the confined
fetch, staging and the macOS bundle swap with first-launch
rollback. Its scope was macOS first: the apply step swaps a
`.app` bundle directory in place on restart. Windows and
Linux reuse the verified manifest, fetch and staging code
unchanged and differ only in install mechanics, which this
task supplies:

- **Windows:** the staged artefact installs over the current
  install directory (or via the signed installer M3-121's
  pipeline publishes), keeping the previous build for the
  same local-only rollback; the running process must never
  swap files it still has open.
- **Linux:** apply per the packaging decision (deb/AppImage/
  flatpak) recorded in ADR 0051's follow-up — the staged
  bundle replaces the installed tree atomically where the
  format allows, with the previous tree kept for rollback.

The trust rules do not change: signature and digest verify
before staging, extraction stays data-only, rollback never
fetches, and the first-launch self-check decides keep or
roll back on every platform. The integration test gains a
per-platform apply case driving the same public preflight
the binary runs.

## Reachability

`spiral-browser --window` startup preflight
(`startup_update_preflight`, M3-31) → platform apply →
first-launch self-check → commit or local rollback,
reached from the same binary modes (`--update-check` stages,
the next `--window` launch applies).

## Result

_Not started._
