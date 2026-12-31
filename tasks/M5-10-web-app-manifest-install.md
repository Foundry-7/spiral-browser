---
id: M5-10
title: Web App Manifest and installation
status: todo
branch:
agent:
depends_on:
  - M3-03
  - M4-04
  - M3-10
owns:
  - crates/spiral-browser/src/pwa.rs
  - crates/spiral-browser/src/window.rs
  - crates/spiral-browser/src/shell.rs
  - crates/spiral-browser/tests/pwa.rs
  - tasks/M5-10-web-app-manifest-install.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test pwa"
  - "just check"
---

# M5-10 — Web App Manifest and installation

## Goal

1. Parse/validate the Web App Manifest (`name`, `short_name`, `start_url`, `scope`, `display`, `theme_color`, `background_color`, `icons`, `shortcuts`, `protocol_handlers`, `share_target`) with same-origin/scope checks and icon decoding/size validation (M4-04).
2. Browser-managed install flow: installability heuristics, explicit user install prompt/UI, installed app entry with its own window/session, uninstall, and `beforeinstallprompt`/`appinstalled` events where supported; track the emerging `<install>`/Web Install API (Chrome 158 beta) as an ADR-gated follow-up rather than a claimed standard.
3. Installed apps run in the same sandboxed per-site renderer model, no elevated permissions beyond explicit grants, and their windows/scope obey origin boundaries; no Spiral-operated web store or telemetry.
4. Prove manifest parsing, icon selection, install/launch/uninstall and scope enforcement via `pwa` tests; Web Install API/installed-app OS integration gaps are named with follow-up tasks.

## Reachability

Page `<link rel=manifest>` → browser manifest fetch/parse → install UI/settings → app window opens `start_url` under the installed origin's profile. Prove with `pwa` loopback tests.

## Result

_Not started._
