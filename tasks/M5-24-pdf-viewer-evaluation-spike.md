---
id: M5-24
title: PDF viewer evaluation spike
status: todo
branch:
agent:
depends_on:
  - M3-59
  - M3-31
owns:
  - docs/research/
  - docs/decisions/
  - spikes/
  - tasks/M5-24-pdf-viewer-evaluation-spike.md
  - CHANGELOG.md
accept:
  - "bash -c 'ls docs/decisions/*-pdf-viewer.md'"
  - "bash scripts/audit-doc-drift.sh"
  - "just check"
---

# M5-24 — PDF viewer evaluation spike

## Goal

1. ADR for a PDF viewer: compare a Spiral-owned subset renderer vs embedding a vetted PDF decoder inside the sandboxed renderer; either way PDF is a second parser for untrusted documents and must live in the renderer sandbox with bounded memory/font/image handling and no JS execution unless explicitly scoped.
2. Threat model untrusted PDFs (embedded JS, forms, external links, fonts/images, encryption) and evaluate accessibility/text selection/print; prototype or benchmark enough to choose; if go, file implementation tasks with behavioural accept; if no-go, keep print-to-PDF only and say so.
3. `mailto`/PDF default handler stays behind M4-45's explicit confirmation; PDF navigation typing/streaming behaviour recorded in ADR.
4. Deliver `docs/decisions/NNNN-pdf-viewer.md`; evaluation/prototype code stays under `spikes/`; no production behaviour changes.

## Integration sketch

Evaluation only; any green-lit viewer implementation must run inside the sandboxed renderer, fetch bytes through the document loader/broker under policy, and expose no file/network/script escape; include an integration sketch in its implementation task.

## Reachability

Evaluation only; deliverable is the ADR and follow-up tasks or no-go record.

## Result

_Not started._
