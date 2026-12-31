---
id: M4-45
title: Installers, default browser and protocol handlers
status: todo
branch:
agent:
depends_on:
  - M3-31
  - M3-120
owns:
  - packaging/
  - scripts/
  - crates/spiral-browser/src/main.rs
  - crates/spiral-browser/src/settings.rs
  - crates/spiral-browser/tests/protocol_handlers.rs
  - docs/decisions/
  - tasks/M4-45-installers-default-browser-protocol-handlers.md
  - CHANGELOG.md
accept:
  - "bash scripts/check-packaging.sh"
  - "cargo test -p spiral-browser --test protocol_handlers"
  - "bash scripts/audit-doc-drift.sh"
  - "just check"
---

# M4-45 — Installers, default browser and protocol handlers

## Goal

1. Installers/packages for macOS (signed/notarised bundle), Windows (signed installer) and Linux (deb/AppImage choice per ADR): reproducible-build notes where the harness allows, uninstaller and update handoff to M3-31/M3-120; no installer telemetry check-in.
2. Default-browser flow and OS registration (`https`, `http` if policy allows, `file` associations, `mailto`/`web+` protocol handlers) behind explicit user confirmation and recorded per-profile settings; unregister cleanly.
3. Protocol handler dispatch validates external URLs through the same URL/egress policy, never executes shell commands, and prompts for unknown schemes; passing links from OS to a Spiral window is tested on macOS/Windows/Linux CI where available.
4. Signing keys remain CI-held/owner-gated (M3-121); local builds produce unsigned development packages and document exact signing steps. `scripts/check-packaging.sh` validates committed package/association manifests (and fails on telemetry/check-in), and `protocol_handlers` tests prove external URL arguments are parsed and dispatched through policy without shell execution.

## Reachability

OS installer/association registration → Spiral binary launch with URL argument → URL parser/navigation policy → windowed session. Prove with `scripts/check-packaging.sh` and `protocol_handlers` dispatch tests.

## Result

_Not started._
