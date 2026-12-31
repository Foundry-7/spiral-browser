---
id: M6-07
title: Next-generation video codecs evaluation (AV2, VVC)
status: todo
branch:
agent:
depends_on:
  - M3-04
  - M4-14
owns:
  - docs/research/
  - docs/decisions/
  - spikes/
  - tasks/M6-07-next-gen-video-codecs-evaluation.md
  - CHANGELOG.md
accept:
  - "bash -c 'ls docs/decisions/*-next-gen-codecs*.md'"
  - "bash scripts/audit-doc-drift.sh"
  - "just check"
---

# M6-07 — Next-generation video codecs evaluation (AV2, VVC)

## Goal

1. Track AV2 (AOMedia spec 1.0, May 2026; no shipping browser/hardware yet) and VVC/H.266 (no mainstream browser support): monitor browser/OS decoder availability, vetted Rust decoders, hardware decode, container/royalty/licence terms and real-site corpus demand (M3-99/M4-35).
2. Deliver a lightweight `docs/decisions/NNNN-next-gen-codecs.md` or re-defer with measured evidence; only when a shipping browser/OS baseline or corpus demand appears should implementation tasks be filed (with licence/fuzz gates).
3. Trigger-gated evaluation only; no production codec work until the ADR/trigger fires.

## Reachability

Evaluation only; deliverable is the watch/decision record and any follow-up tasks when triggered.

## Result

_Not started._
