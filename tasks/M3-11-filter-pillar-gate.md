---
id: M3-11
title: Filter pillar gate — Corpus-A conformance + breakage panel
status: todo
branch:
agent:
depends_on:
  - M2-11
  - M3-19
owns:
  - crates/spiral-filter/
  - crates/spiral-network/
  - crates/spiral-browser/
  - tests/
  - docs/research/
  - docs/decisions/
  - tasks/M3-11-filter-pillar-gate.md
accept:
  - "cargo run --release --manifest-path tests/filter-corpus-a/Cargo.toml"
  - "just check"
---

# M3-11 — Filter pillar gate — Corpus-A conformance + breakage panel

The PLAN/audit §10 gate for Pillar 3: build Corpus-A (conformance corpus: 100% pass-or-fail-closed, SRI/CSP/Signed-Exchange fail-to-untransformed requirements) and the breakage panel vs the network-only baseline, run both harnesses, and record the default-on decision in an ADR. Until this passes, filtering stays default-OFF (current posture). No wired byte transform exists today beyond network blocking + unwired cosmetic — this task also prices building that transform.

## Reachability

The filter runs where navigation fetches run: the renderer client after M3-19 (today only the headless `slice.rs` path installs it; the shell does not). Corpus-A and the breakage panel run through that path. Default stays OFF until this gate passes.

## Result

_Not started._
