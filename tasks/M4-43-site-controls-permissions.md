---
id: M4-43
title: Site controls: permission prompts and per-site settings
status: todo
branch:
agent:
depends_on:
  - M3-36
  - M3-34
  - M3-55
owns:
  - crates/spiral-browser/src/permissions.rs
  - crates/spiral-browser/src/local_network.rs
  - crates/spiral-browser/src/window.rs
  - crates/spiral-browser/src/site_controls.rs
  - crates/spiral-browser/tests/site_permissions.rs
  - tasks/M4-43-site-controls-permissions.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test site_permissions"
  - "just check"
---

# M4-43 — Site controls: permission prompts and per-site settings

## Goal

1. Unified permission broker/UI for camera, microphone, geolocation, notifications, clipboard, fullscreen, MIDI, screen capture and related capabilities: prompt once, remember per origin/profile, revoke/reset, defaults deny; Permissions-Policy (M2-11) sets the ceiling and agent/MCP surfaces never self-grant.
2. Site settings UI per origin listing granted/denied permissions, storage usage, cookies and reset controls; pending request indicators and timeout-safe prompt cancellation (M3-127 integration).
3. Permission changes take effect immediately in live renderers and are enforced in the browser/API implementation (not just UI); private/workspace profiles isolate decisions as specified.
4. Prove every permission deny/allow/persist/revoke path and Permissions-Policy ceiling via `site_permissions` tests; OS-level prompts (camera/mic/screen) are recorded as platform follow-ups if not deliverable here.

## Integration sketch

Renderer API call → browser permission broker (origin, top-level site, feature policy check, stored decision) → prompt window if undecided → capability token/verdict returned over IPC; OS device access only in the browser/helper process, never the sandboxed renderer. New IPC permission messages bump `PROTOCOL_VERSION` and carry origin binding.

## Reachability

Page script/DOM API → renderer permission request → browser permission UI/decision → API result/device stream. Prove with `site_permissions` tests.

## Result

_Not started._
