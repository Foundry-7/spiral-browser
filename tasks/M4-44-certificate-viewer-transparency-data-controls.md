---
id: M4-44
title: Certificate viewer, transparency and data controls
status: todo
branch:
agent:
depends_on:
  - M3-59
  - M3-56
  - M2-11
owns:
  - crates/spiral-browser/src/certificates.rs
  - crates/spiral-browser/src/data_controls.rs
  - crates/spiral-browser/src/window.rs
  - crates/spiral-network/src/policy.rs
  - crates/spiral-browser/tests/security_ui.rs
  - tasks/M4-44-certificate-viewer-transparency-data-controls.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test security_ui"
  - "just check"
---

# M4-44 — Certificate viewer, transparency and data controls

## Goal

1. Certificate/connection viewer: chain, subject/issuer, validity, SANs, HSTS state, negotiated protocol/cipher and error details; per-site explicit override path for TLS/mixed-content/CSP refusals that is recorded and never a silent downgrade. No override for hard certificate failures unless policy explicitly allows a recorded exception.
2. Certificate Transparency inclusion checks in the policy layer with an ADR/measurement before any claim; viewer shows honest status until then; reporting/telemetry-free CT verification design (no silent third-party phone-home beyond user-configured CT logs).
3. Data controls: clear history/cookies/storage/cache globally and per-site, third-party cookie toggle over the partitioned jar, storage usage view, "forget site on close" with crash-safe completion; filter UI (blocked count, allowlist, list management) only after M3-11's gate.
4. Prove cert-viewer/override recording, data clearing across partitions, crash-safe forget-on-close and third-party toggles via `security_ui` tests.

## Integration sketch

Browser-owned network/policy supplies certificate/connection metadata to the viewer; overrides are stored per origin and applied only by the browser navigation client. Data controls call profile stores directly; renderer receives only permission/storage-cleared notifications. Never expose raw key material; any new IPC bumps `PROTOCOL_VERSION`.

## Reachability

`main.rs --window` → security/data UI → browser policy/stores/provider metadata; prove with `security_ui` tests.

## Result

_Not started._
