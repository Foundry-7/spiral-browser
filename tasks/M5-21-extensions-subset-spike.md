---
id: M5-21
title: Extensions subset evaluation spike (ADR)
status: todo
branch:
agent:
depends_on:
  - M2-18
  - M3-20
  - M3-61
owns:
  - docs/research/
  - docs/decisions/
  - spikes/
  - crates/spiral-browser/
  - tasks/M5-21-extensions-subset-spike.md
  - CHANGELOG.md
accept:
  - "bash -c 'ls docs/decisions/*-extensions*.md'"
  - "bash scripts/audit-doc-drift.sh"
  - "just check"
---

# M5-21 — Extensions subset evaluation spike (ADR)

## Goal

1. Per ADR 0035 §8.1 direction, evaluate a **capability-granted extensions subset**, not full WebExtensions: sandboxed extension process/context, declarative manifest subset (content scripts, limited APIs, web-accessible resources), signed sideloaded packages only, no Spiral-operated store.
2. Pre-register kill criteria (API-surface cost, corpus breakage, filter-pillar interaction, security model) and prototype enough to measure them; every extension gets origin × action × data-class grants and ledgered egress, never reads the credential data class, and cannot silently grant itself pages.
3. Deliver `docs/decisions/NNNN-extensions-subset.md` with go/no-go and, if go, follow-up implementation task files with behavioural accept; if no-go, record fallback kept (built-in filter/reader/agent features only).
4. Evaluation/prototype code stays under `spikes/` unless the ADR green-lights production work; no production crate changes in this task.

## Integration sketch

Evaluation only; any green-lit implementation must carry an integration sketch for extension package verification → extension host/process sandbox → capability broker/egress ledger → page injection/CSP interaction. No extension code executes in the browser process.

## Reachability

Evaluation only; no binary capability made reachable. Deliverable is the ADR and follow-up tasks or no-go record.

## Result

_Not started._
