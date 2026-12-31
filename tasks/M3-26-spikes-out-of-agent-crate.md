---
id: M3-26
title: Move decided M2 spikes out of spiral-agent
status: claimed
branch: task/M3-26
agent: opencode/openrouter/~deepseek/deepseek-flash-latest
depends_on:
  - M3-20
owns:
  - crates/spiral-agent/
  - spikes/
  - Cargo.toml
  - Cargo.lock
  - scripts/audit-orphan-exports.sh
  - tasks/M3-26-spikes-out-of-agent-crate.md
  - CHANGELOG.md
accept:
  - "bash -c 'test -d spikes && ! grep -rqE \"bonsai|foundation_models|approver_model\" crates/spiral-agent/src'"
  - "cargo test -p spiral-agent"
  - "just check"
---

# M3-26 — Move decided M2 spikes out of spiral-agent

ADR 0033 rule 8 (audit finding P8). `spiral-agent` is about 19,800
lines and carries spike code whose ADRs have already decided:
Apple Foundation Models voice (ADRs 0024/0025), Bonsai 1-bit/ternary
(ADR 0026), approver-model sensitivity (ADR 0018), and the eval
dataset importers that only the harness uses. Production surface
and spike surface share one crate, one orphan-export audit and one
review tier.

## Goal

Spike and evaluation code moves under `spikes/<name>/` as
standalone crates outside the workspace gate (like
`tests/parser-wpt`), each with a README naming its ADR and how to
re-run it. `spiral-agent` keeps only what the browser uses:
contracts, providers, policy, gate, vault, ledger, approval
summaries and the eval harness core that its own tests need.
Record which pieces stayed and why in the Result. Line counts
before and after go in the Result.

## Reachability

Production reachability unchanged (`spiral-browser` → `AgentRuntime`
→ gate). The accept check proves the spike modules left the crate.

## Result

_Not started._
