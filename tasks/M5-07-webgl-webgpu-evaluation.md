---
id: M5-07
title: WebGL and WebGPU evaluation spike
status: todo
branch:
agent:
depends_on:
  - M3-12
  - M4-16
owns:
  - docs/research/
  - docs/decisions/
  - tasks/M5-07-webgl-webgpu-evaluation.md
  - CHANGELOG.md
accept:
  - "bash -c 'ls docs/decisions/*-webgl-webgpu.md'"
  - "bash scripts/audit-doc-drift.sh"
  - "just check"
---

# M5-07 — WebGL and WebGPU evaluation spike

## Goal

1. Measure the real paint-op gap and GPU-process architecture between the
   M3-12 tile seam, M4-16 Canvas 2D and the now-Baseline WebGL 2 / WebGPU
   APIs (WebGPU reached Baseline in January 2026); deliver
   `docs/decisions/NNNN-webgl-webgpu.md` with a go/no-go for each and
   pre-registered criteria (conformance subset, memory/speed, driver attack
   surface, process isolation).
2. Record how shaders/contexts would run without giving untrusted pages
   raw GPU device access outside the sandbox (GPU process vs renderer
   integration), and how shader compilation/validation is bounded.
3. Green-lit implementation steps are ticketed with behavioural accept
   before this task is done; a no-go records the fallback kept. Evaluation
   only: no WebGL/WebGPU runtime implementation lands here.

## Reachability

Evaluation only; no binary capability is made reachable. The deliverable is
the ADR and, for each green-light, follow-up task files under `tasks/`.

## Result

_Not started._
