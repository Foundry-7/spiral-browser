---
id: M6-03
title: Powerful device APIs evaluation and ADR (USB, Bluetooth, Serial, HID, NFC)
status: todo
branch:
agent:
depends_on:
  - M4-43
owns:
  - docs/research/
  - docs/decisions/
  - spikes/
  - crates/spiral-browser/
  - tasks/M6-03-powerful-device-apis-evaluation-adr.md
  - CHANGELOG.md
accept:
  - "bash -c 'ls docs/decisions/*-device-apis*.md'"
  - "bash scripts/audit-doc-drift.sh"
  - "just check"
---

# M6-03 — Powerful device APIs evaluation and ADR (USB, Bluetooth, Serial, HID, NFC)

## Goal

1. Evaluate the powerful device APIs WebUSB, Web Bluetooth, Web Serial, Web HID and Web NFC against Spiral's privacy/security model: per-device permission chooser, origin binding, fingerprinting/supercookie risk, browser/helper process architecture, OS-specific backends, test hardware CI feasibility and attack surface of descriptor/parser code.
2. Pre-register a strict criteria list per API and recommend a subset ordering or no-go; default posture is deny/unimplemented unless a real user-approved use case and maintainable Rust implementation exist. Prefer a single shared device-permission/IO broker design over five ad-hoc stacks.
3. Deliver `docs/decisions/NNNN-device-apis.md` with go/no-go per API and follow-up tasks/integration sketches for any go; evaluation only, prototype under `spikes/`, no production changes.

## Integration sketch

Evaluation only; any green-lit API must use a browser/helper process with explicit per-device user choice, origin/workspace scoping, no silent device enumeration and bounded IPC; renderer never gets raw device handles.

## Reachability

Evaluation only; deliverable is the ADR and follow-up tasks or no-go record.

## Result

_Not started._
