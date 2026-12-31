---
id: M6-04
title: WebNN evaluation spike
status: todo
branch:
agent:
depends_on:
  - M3-12
  - M5-07
owns:
  - docs/research/
  - docs/decisions/
  - spikes/
  - tasks/M6-04-webnn-evaluation-spike.md
  - CHANGELOG.md
accept:
  - "bash -c 'ls docs/decisions/*-webnn*.md'"
  - "bash scripts/audit-doc-drift.sh"
  - "just check"
---

# M6-04 — WebNN evaluation spike

## Goal

1. Evaluate the Web Neural Network API (WebNN) state, backends (OS ML accelerators/CPU) and privacy implications (fingerprinting device capabilities, model/data egress, permission model); compare with on-device advisory/model infrastructure already in `spiral-agent` and the agent's opt-in policy.
2. Deliver `docs/decisions/NNNN-webnn.md` with go/no-go and pre-registered criteria; if go, file follow-up tasks with an integration sketch for a browser/helper-process ML backend and explicit permission; otherwise record no-go with fallback kept (agent-side local models only).
3. Evaluation only; any prototype stays under `spikes/`; no production changes.

## Integration sketch

Evaluation only; do not grant untrusted renderer pages direct accelerator access without a permission/process boundary; any implementation task must name the helper/process and egress model.

## Reachability

Evaluation only; deliverable is the ADR and follow-up tasks or no-go record.

## Result

_Not started._
