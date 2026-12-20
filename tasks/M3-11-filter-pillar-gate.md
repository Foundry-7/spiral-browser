---
id: M3-11
title: Filter pillar gate — Corpus-A conformance + breakage panel
status: todo
branch:
agent:
depends_on:
  - M2-11
owns:
  - crates/spiral-filter/
  - crates/spiral-network/
  - crates/spiral-browser/
  - tests/
  - docs/research/
  - docs/decisions/
accept:
  - "cargo test -p spiral-filter -p spiral-network"
  - "cargo deny check"
  - "just check"
---

# M3-11 — Filter pillar gate — Corpus-A conformance + breakage panel

The PLAN/audit §10 gate for Pillar 3: build Corpus-A (conformance corpus: 100% pass-or-fail-closed, SRI/CSP/Signed-Exchange fail-to-untransformed requirements) and the breakage panel vs the network-only baseline, run both harnesses, and record the default-on decision in an ADR. Until this passes, filtering stays default-OFF (current posture). No wired byte transform exists today beyond network blocking + unwired cosmetic — this task also prices building that transform.
