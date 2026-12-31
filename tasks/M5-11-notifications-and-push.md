---
id: M5-11
title: Notifications and Push (ADR + implementation)
status: todo
branch:
agent:
depends_on:
  - M3-03
  - M4-43
owns:
  - crates/spiral-browser/src/notifications.rs
  - crates/spiral-browser/src/push.rs
  - crates/spiral-browser/src/window.rs
  - crates/spiral-browser/tests/notifications.rs
  - docs/decisions/
  - tasks/M5-11-notifications-and-push.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test notifications"
  - "bash scripts/audit-doc-drift.sh"
  - "just check"
---

# M5-11 — Notifications and Push (ADR + implementation)

## Goal

1. Notifications API: `Notification` permission flow through M4-43, `showNotification`/`requestPermission`, notification title/body/icon/tag/renotify/actions/silent/requireInteraction subset, click/close events routed to the owning service worker/page, OS notification bridge on macOS/Windows/Linux with user-configurable global/per-site disable.
2. Push API: ADR first for the push transport/privacy model (no default Spiral push service; user-configured or standards-based Web Push endpoint; VAPID key handling; subscription storage per origin), then implementation of `PushManager.subscribe`/`getSubscription` and push event delivery to the service worker under origin scope.
3. Notifications/push payloads from the network are untrusted: bounded size, no script execution, origin labelled, permission required, and no push service URL/identifier leaks across profiles/private windows. Private windows deny push.
4. Prove permission/display/click routing and deny paths via `notifications` tests; if the ADR rejects a built-in push service, record the external-endpoint-only outcome and update this task to the recorded subset.

## Integration sketch

Service worker/page → browser NotificationStore/PushManager → OS notification helper (browser/helper process, no renderer OS access) and push endpoint network client through browser egress policy; push messages enter the browser then wake the registered service worker with origin validation. Any new IPC message bumps `PROTOCOL_VERSION`; secrets/keys stay browser-side.

## Reachability

Service worker/page API → browser permission/store → OS notification/network push → service worker event. Prove with `notifications` tests and loopback push mock.

## Result

_Not started._
