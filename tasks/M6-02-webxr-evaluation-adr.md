---
id: M6-02
title: WebXR evaluation and ADR
status: todo
branch:
agent:
depends_on:
  - M3-12
  - M4-16
  - M5-07
owns:
  - docs/research/
  - docs/decisions/
  - spikes/
  - tasks/M6-02-webxr-evaluation-adr.md
  - CHANGELOG.md
accept:
  - "bash -c 'ls docs/decisions/*-webxr*.md'"
  - "bash scripts/audit-doc-drift.sh"
  - "just check"
---

# M6-02 — WebXR evaluation and ADR

## Goal

1. Evaluate WebXR (immersive-vr/ar, inline sessions) over the M3-12 GPU compositor and M5-07 WebGL/WebGPU decision: device/runtime integration (OpenXR where available), stereo/XR frame timing, permission prompts, tracking data privacy, and browser-chrome handoff.
2. Pre-register feasibility criteria (headset/runtime availability, GPU seam readiness, security/attack surface, maintenance cost) and deliver `docs/decisions/NNNN-webxr.md` with go/no-go and follow-up tasks if go; otherwise record no-go and fallback kept (inline 3D via WebGL/WebGPU only).
3. Evaluation only; prototype under `spikes/`; no production changes.

## Integration sketch

Evaluation only; any green-lit implementation must keep XR device access outside the sandboxed renderer via a browser/helper process, with explicit permission and bounded IPC; include an integration sketch in implementation tasks.

## Reachability

Evaluation only; deliverable is the ADR and follow-up tasks or no-go record.

## Result

_Not started._
