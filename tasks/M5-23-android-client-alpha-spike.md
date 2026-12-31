---
id: M5-23
title: Android client alpha spike
status: todo
branch:
agent:
depends_on:
  - M3-06
  - M4-16
owns:
  - docs/research/
  - docs/decisions/
  - spikes/
  - tests/
  - tasks/M5-23-android-client-alpha-spike.md
  - CHANGELOG.md
accept:
  - "bash -c 'ls docs/research/*android*'"
  - "bash scripts/audit-doc-drift.sh"
  - "just check"
---

# M5-23 — Android client alpha spike

## Goal

1. Per product map §8.3, spike a headless fetch → parse → layout → paint run on an Android device/emulator under the M3-06 real-site corpus; measure memory, time-to-first-frame and touch/viewport-media behaviour against the desktop baseline.
2. Evaluate a native shell (Kotlin) over the shared Rust core, sandboxing/seccomp/Landlock applicability on Android, storage/profile paths, touch/IME/viewport quirks and update/distribution constraints; record exact missing surfaces with measurements.
3. Deliver `docs/research/2026-…-android-spike.md` + ADR go/no-go with follow-up tasks if go, or a no-go record with fallback kept. Prototype stays under `spikes/`; no production crate/shell changes.
4. iOS stays ADR-only as product map says; do not create iOS tasks here.

## Integration sketch

Evaluation only; any green-lit Android implementation must name the sandbox/process model, browser-owned network boundary and storage profile paths in its own ADR/tasks.

## Reachability

Evaluation only; deliverable is research/ADR evidence and follow-up tasks or no-go.

## Result

_Not started._
