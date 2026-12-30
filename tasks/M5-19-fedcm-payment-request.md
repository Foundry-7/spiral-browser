---
id: M5-19
title: FedCM and Payment Request APIs
status: todo
branch:
agent:
depends_on:
  - M5-18
  - M3-56
owns:
  - crates/spiral-vortex/
  - crates/spiral-browser/
  - crates/spiral-browser/tests/page_identity_payments.rs
  - docs/decisions/
  - tasks/M5-19-fedcm-payment-request.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test page_identity_payments"
  - "bash scripts/audit-doc-drift.sh"
  - "just check"
---

# M5-19 — FedCM and Payment Request APIs

## Goal

1. FedCM subset: `navigator.credentials.get({identity})`, `Federation` config fetch/accounts/assertion endpoints through the browser (not renderer) with well-known/config validation, account chooser UI, IdP sign-in status, disconnect and permission/third-party-cookie-independent flow; privacy controls (no silent correlation, user dismissal remembered).
2. Payment Request API subset: `new PaymentRequest(methods, details, options)`, `canMakePayment`, `show()` with browser-owned payment sheet, `PaymentResponse.complete()`, basic-card/URL-based payment method data validation; Payment Handler API evaluation (service worker payment handlers) recorded as ADR/follow-up if deferred.
3. Both surfaces are browser-mediated and origin/secure-context gated; IdP/payment network calls obey egress policy, never expose other sites' cookies/identities, and never auto-approve; agent/MCP surfaces cannot trigger or observe them.
4. Prove FedCM account chooser/assertion and PaymentRequest sheet/complete with loopback IdP/payment test endpoints via `page_identity_payments`; rejected/unavailable methods fail closed.

## Integration sketch

Renderer JS API → browser identity/payment broker UI (trusted chrome) → browser network client for FedCM/payment endpoints under policy → validated assertion/payment response returned to renderer. No renderer access to IdP cookies, payment credentials or cross-origin network; any IPC addition bumps `PROTOCOL_VERSION`.

## Reachability

Page script → Vortex FedCM/PaymentRequest bindings → browser UI/network broker → promise/events. Prove with `page_identity_payments` loopback tests.

## Result

_Not started._
