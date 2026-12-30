---
id: M6-05
title: HTML-in-Canvas evaluation spike
status: todo
branch:
agent:
depends_on:
  - M4-16
  - M4-34
owns:
  - docs/research/
  - docs/decisions/
  - spikes/
  - tasks/M6-05-html-in-canvas-evaluation.md
  - CHANGELOG.md
accept:
  - "bash -c 'ls docs/decisions/*-html-in-canvas*.md'"
  - "bash scripts/audit-doc-drift.sh"
  - "just check"
---

# M6-05 — HTML-in-Canvas evaluation spike

## Goal

1. Track the emerging HTML-in-Canvas API (Chrome 157 beta, November 2026: layout/draw/sync primitives for rendering HTML inside `<canvas>` with accessible fallback); assess spec stability, accessibility tree/layout interactions, security (same-origin drawing, taint) and performance against Spiral's paint/DOM architecture.
2. Prototype only under `spikes/` if feasible; deliver `docs/decisions/NNNN-html-in-canvas.md` with a go/no-go and watch trigger; if go, file implementation tasks after the feature reaches stronger cross-browser signal/Baseline.
3. Evaluation only; no production API or claim until an ADR green-lights it.

## Integration sketch

Evaluation only; any green-lit implementation must preserve canvas origin/taint rules, accessibility exposure (M4-34) and renderer sandbox boundaries; include an integration sketch in follow-up tasks.

## Reachability

Evaluation only; deliverable is the ADR/watch record and any follow-up tasks.

## Result

_Not started._
