---
id: M5-22
title: Account-free sync evaluation and pairing spike
status: todo
branch:
agent:
depends_on:
  - M4-38
  - M4-39
  - M3-56
owns:
  - docs/research/
  - docs/decisions/
  - spikes/
  - crates/spiral-storage/
  - tasks/M5-22-account-free-sync-spike.md
  - CHANGELOG.md
accept:
  - "bash -c 'ls docs/decisions/*-sync*.md'"
  - "bash scripts/audit-doc-drift.sh"
  - "just check"
---

# M5-22 — Account-free sync evaluation and pairing spike

## Goal

1. Per ADR 0035 §8.2, deliver ADR + prototype for account-free sync: encrypted export/import bundle first (bookmarks/settings; passwords separate key/opt-in), direct device pairing (QR/short-code, device keys, LAN/user relay), optional bring-your-own-server protocol; no Spiral-hosted sync service.
2. Data-class defaults per product map; conflict policy (per-item last-write-wins vs richer merge) decided with test vectors; vetted crypto crates only, keys never sent to any Spiral service, pairing/relay traffic authenticated and encrypted end-to-end.
3. Threat model and pre-registered tests (tamper, replay, wrong device, revoked device, lost device); prototype stays under `spikes/` unless ADR green-lights production work; follow-up implementation tasks filed if go.
4. Deliver `docs/decisions/NNNN-sync.md` with go/no-go and exact follow-up tasks; no production behaviour changes in this task.

## Integration sketch

Evaluation only; any green-lit implementation must carry an integration sketch for pairing/relay egress through the browser's network policy and egress ledger, key storage in the profile vault/keychain, and no credential data on the wire by default.

## Reachability

Evaluation only; deliverable is the ADR and follow-up tasks or no-go record.

## Result

_Not started._
