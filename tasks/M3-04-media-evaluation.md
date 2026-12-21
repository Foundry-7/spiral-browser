---
id: M3-04
title: Media stack evaluation (MSE/ClearKey; Widevine gate)
status: todo
branch:
agent:
depends_on:
  - M3-01
  - M3-24
owns:
  - crates/spiral-browser/
  - docs/research/
  - docs/decisions/
  - tasks/M3-04-media-evaluation.md
accept:
  - "bash -c 'ls docs/decisions/*-media-stack.md'"
  - "bash scripts/audit-doc-drift.sh"
---

# M3-04 — Media stack evaluation (MSE/ClearKey; Widevine gate)

Evaluate the media stack per PLAN: MSE and ClearKey paths first, decoded via the existing image/media plumbing where possible. Widevine only after a legal/trust ADR — default is no (PLAN decision gate). Deliverable is the evaluation + decision record; implementation follows whatever it green-lights.

## Reachability

Evaluation task: no code is made reachable. The deliverable is `docs/decisions/NNNN-media-stack.md`, and every implementation step it green-lights is ticketed as its own task with behavioural accept before this task is marked done.

## Result

_Not started._
