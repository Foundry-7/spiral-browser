---
id: M4-51
title: Speedometer upstream completion run and score
status: todo
branch:
agent:
depends_on:
  - M3-101
  - M3-10
  - M3-75
  - M3-91
  - M4-17
  - M4-18
  - M4-21
  - M4-28
  - M4-48
  - M4-49
  - M4-50
owns:
  - tests/
  - tasks/M4-51-speedometer-upstream-completion-run.md
  - CHANGELOG.md
accept:
  - "cargo run --release --manifest-path tests/speedometer/Cargo.toml"
  - "just check"
---

# M4-51 — Speedometer upstream completion run and score

## Goal

1. Once the M3-101 blocker tasks clear, vendor the pinned upstream Speedometer 3.x workload payloads (~104 MiB under `suites/`, same pinned commit and MANIFEST provenance) and remove the re-deferral path.
2. Run the vendored suite through the shell/renderer driver (M3-101 harness) to completion on the named machine; publish the suite score with machine, commit, method and raw per-suite numbers, or re-defer again with fresh measured blockers naming owning tasks — never present the M3-46 workload baseline as a suite score.
3. Keep fail-closed drift checks: any initialised entry must produce a score/completion report, missing surfaces must remain pinned and owned, and the harness must exit non-zero if the suite fails halfway or checksums/drift change silently.
4. Update `tests/speedometer/README.md`, `MANIFEST.txt`, `blockers.tsv`/results and `docs/research/` with exact commands/outcomes and legal licence notes for vendored payloads; prove the accept commands.

## Reachability

`cargo run --release --manifest-path tests/speedometer/Cargo.toml` → vendored Speedometer entry → `ShellApp`/per-site renderer/broker/frame → measured suite results. No score claimed until the full suite completes.

## Result

_Not started._
