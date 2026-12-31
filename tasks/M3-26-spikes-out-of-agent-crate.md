---
id: M3-26
title: Move decided M2 spikes out of spiral-agent
status: done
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

Production reachability is unchanged: `spiral-browser` → `AgentRuntime`
→ `EnforcementGate` (contracts, providers, policy, gate, vault,
ledger, approval summaries and the eval harness core stay in
`spiral-agent`). The browser's existing `AgentRuntime` and settings
surface also reach the decided Tier 1/Tier 2 voice/component symbols
through `spiral-agent`'s re-exports of `spikes/advisory-tier1` and
`spikes/advisory-tier2`; shell enablement of those voices remains
M3-33. The accept check proves the spike modules left
`crates/spiral-agent/src`.

## Result

Moved the decided M2 spike/evaluation code out of `spiral-agent` into
standalone, workspace-excluded crates under `spikes/`, each with a
README naming its ADR/record and re-run commands, and moved the shared
Tier 0 advisory contract to `crates/spiral-agent/advisory-core`.

Pieces moved:

- `spikes/advisory-tier1/` — Apple Foundation Models voice (ADRs
  0024/0025): `advisory_voice.rs` content, Swift shim, `build.rs`,
  `examples/advisory_tier1_eval.rs`; 15 colocated tests.
- `spikes/advisory-tier2/` — Bonsai 1-bit/ternary component voice
  (ADR 0026): `advisory_bonsai.rs` content and
  `examples/advisory_bonsai_eval.rs`; 9 colocated tests.
- `spikes/approver-sensitivity/` — simulated approver models (ADR
  0018) plus the sensitivity/budget/standing-grant/bombing/forwarding
  measurements; 8 unit + 11 integration tests.
- `spikes/eval-datasets/` — external eval dataset importers
  (M2-26/M2-30) plus their conversion/baseline tests; 9 unit + 11
  integration tests.
- `crates/spiral-agent/src/approver.rs`, `eval_datasets.rs`,
  `advisory_bonsai.rs`, `swift/advisory_voice.swift` and `build.rs`
  are deleted from `spiral-agent`.

Pieces that stayed, and why:

- Contracts, providers (including `LlamaCppProvider`), policy, schema,
  gate, approvals/approval summaries, ask budget, standing grants,
  vault, ledger, prompt cache/token estimates/spend window,
  models.dev, trust and the eval harness core are browser-used or
  shared production machinery (M3-26 Goal).
- The Tier 0 advisory signals/facts, classifier/verifier, corpus and
  model-choice data are shared by production and the spike crates, so
  they are now in the `spiral-advisory-core` workspace subcrate;
  `spiral-agent`'s `advisory*.rs` files are thin re-export facades
  (and `advisory_escalation.rs` keeps the provider-backed Tier 3
  escalation plus the re-exported facts-only payload contract).
- `eval_harness.rs` keeps the fake-origin harness, baselines, fault
  injection and a generic `Approver`/`ApproverPolicy` injection seam
  (with the perfect baseline) that the spike crate and its tests use.
- The Tier 1/Tier 2 runtime remains reachable by the browser's
  existing `AgentRuntime`/settings surface through path dependencies
  and glob/explicit re-exports in `spiral-agent` (the ADR 0024/0025/
  0026 decided outcome; re-homing the browser consumer would need
  `crates/spiral-browser/src/agent.rs`, outside this task's `owns:`).
  This is recorded as a deviation from stacking the crate totally
  outside the build graph under AGENTS.md §4; the spike crates are
  excluded from the workspace member gate (`exclude = ["spikes"]`) and
  their tests are run via `--manifest-path`.

Line counts (before → after):

- `crates/spiral-agent/src/**/*.rs`: **20,383 → 14,174** lines
  (the remainder includes thin facades).
- New shared `crates/spiral-agent/advisory-core/src/**/*.rs`:
  **2,174** lines.
- New `spikes/**/*.rs` (sources, tests, examples): **5,374** lines
  (spike sources alone 4,033).
- All `.rs` under `crates/spiral-agent/` (including core, tests,
  examples): **21,876 → 16,743** lines.

Audit script: `scripts/audit-orphan-exports.sh` now discovers nested
workspace members (so `spiral-advisory-core` is audited) and includes
spike `src/tests/examples` as consumer-only corpus for the production
APIs they re-export/import; its `--self-test` still passes.

Commands run (each its own call):

- `bash scripts/doctor.sh` — healthy.
- `cargo test --manifest-path spikes/advisory-tier1/Cargo.toml` —
  15 passed.
- `cargo test --manifest-path spikes/advisory-tier2/Cargo.toml` —
  9 passed.
- `cargo test --manifest-path spikes/approver-sensitivity/Cargo.toml` —
  8 unit + 11 integration passed.
- `cargo test --manifest-path spikes/eval-datasets/Cargo.toml` —
  9 unit + 11 integration passed.
- `cargo test -p spiral-agent -p spiral-advisory-core` — 114 unit +
  8 integration passed (spiral-agent) plus the advisory-core tests.
- `cargo clippy --locked --workspace --all-targets -- -D warnings` —
  clean (one derived-Default fix on `EvalOptions`).
- `bash scripts/audit-orphan-exports.sh` — 0 orphan exports across 25
  crates audited (including `spiral-agent/advisory-core`).
- `bash scripts/audit-orphan-exports.sh --self-test` — all three
  fixture assertions OK.
- `bash scripts/audit-doc-drift.sh` — 0 findings across 19 checks.
- `bash -c 'test -d spikes && ! grep -rqE "bonsai|foundation_models|approver_model" crates/spiral-agent/src'`
  — pass.
- `cargo test -p spiral-agent` — pass.
- `just check` — ALL GREEN (fmt, clippy, workspace tests, build,
  orphan-exports, tool-coverage, doc-drift).

No leftover work is created by this task: browser voice enablement
remains the existing M3-33 ticket, and the moved spike harnesses are
re-run through their README commands.
