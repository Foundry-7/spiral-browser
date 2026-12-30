---
id: M5-18
title: WebAuthn, passkeys and Credential Management
status: todo
branch:
agent:
depends_on:
  - M4-20
  - M4-43
  - M4-38
owns:
  - crates/spiral-vortex/
  - crates/spiral-browser/
  - crates/spiral-agent/
  - crates/spiral-browser/tests/page_webauthn.rs
  - docs/decisions/
  - tasks/M5-18-webauthn-passkeys-credential-management.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test page_webauthn"
  - "bash scripts/audit-doc-drift.sh"
  - "just check"
---

# M5-18 — WebAuthn, passkeys and Credential Management

## Goal

1. WebAuthn Level 2/3 subset: `navigator.credentials.create/get` for public-key credentials, platform authenticator/passkey flows via OS APIs (macOS AuthenticationServices/Windows WebAuthn/Linux libfido2 or platform service per ADR), resident/discoverable credentials, user verification, attestation posture per ADR, conditional mediation/autofill integration.
2. Credential Management API for passwords: `PasswordCredential`/`Credential` get/store over the internal vault/OS keychain from the M4 plan; save/update prompts only on successful form submission and exact origin, never agent/extension readable; credential-class data stays outside `spiral-agent` and MCP surfaces.
3. Origin binding and phishing checks: RP ID must be a registrable-domain suffix of the caller origin, secure context only, cross-origin iframe WebAuthn requires permissions policy; no silent credential access; user-visible credential picker/confirmation.
4. Prove credential creation/get round-trip with a software authenticator fixture, RP-ID/origin refusal, vault save/autofill and agent isolation via `page_webauthn` tests/ADR.

## Integration sketch

Renderer WebAuthn/Credential API → browser credential broker (origin/RP-ID permission + user gesture) → OS authenticator/keychain or internal encrypted vault → signed assertion/attestation back to renderer; no private keys/credential-class data enter renderer, agent gate, or logs. Platform calls stay in browser/helper process; any IPC bumps `PROTOCOL_VERSION`.

## Reachability

Page script on HTTPS/loopback → Vortex WebAuthn/Credential bindings → browser broker → OS/vault → promise result. Prove with software authenticator test page and browser tests.

## Result

_Not started._
