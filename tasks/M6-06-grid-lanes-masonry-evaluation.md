---
id: M6-06
title: CSS grid lanes and masonry evaluation
status: todo
branch:
agent:
depends_on:
  - M3-119
  - M3-93
owns:
  - docs/research/
  - docs/decisions/
  - spikes/
  - tasks/M6-06-grid-lanes-masonry-evaluation.md
  - CHANGELOG.md
accept:
  - "bash -c 'ls docs/decisions/*-grid-lanes*.md'"
  - "bash scripts/audit-doc-drift.sh"
  - "just check"
---

# M6-06 — CSS grid lanes and masonry evaluation

## Goal

1. Track CSS grid lanes (`display: grid-lanes`, Safari 27.2 `fit-tolerance` rename, Chrome experimentation) and the masonry layout proposal; compare browser syntax convergence/risks, spec status and interoperability tests before implementing.
2. Deliver `docs/decisions/NNNN-grid-lanes.md` with go/no-go and pre-registered criteria after M3-119/M3-93 grid/table foundations; if go, file an implementation task with layout-wpt tests; otherwise record watch trigger and fallback kept (existing grid/flex/columns patterns).
3. Evaluation only; no production CSS claims until the ADR green-lights it.

## Reachability

Evaluation only; deliverable is the ADR/watch record and any follow-up task.

## Result

_Not started._
