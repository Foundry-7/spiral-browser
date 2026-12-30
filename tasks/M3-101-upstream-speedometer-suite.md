---
id: M3-101
title: Upstream Speedometer suite run
status: claimed
branch: task/M3-101
agent: opencode/openrouter/~deepseek/deepseek-flash-latest
depends_on:
  - M3-46
owns:
  - tests/
  - tasks/M3-101-upstream-speedometer-suite.md
  - CHANGELOG.md
accept:
  - "cargo run --release --manifest-path tests/speedometer/Cargo.toml"
  - "just check"
---

# M3-101 — Upstream Speedometer suite run

Filed verbatim from `docs/research/2026-12-measurement-depth-2.md`
(M3-46's research doc, written because the runner's scope
check admits only the claiming task's own file under
`tasks/`).

Vendor/run the upstream Speedometer 3.x suite through a
driving harness (DOM queries, rAF, timers across frames;
BiDi or shell-pump driving), publish the suite score with
machine and method, or re-defer with measured blockers per
missing surface. No workload number may be presented as a
Speedometer score meanwhile — M3-46's workload baseline is
not the suite.

## Reachability

`tests/speedometer` harness drives the shell/renderer
path the suite needs; the published score (or the named
blockers) lands in `gates/M3.md` via the harness output.
The harness must run the vendored suite to completion or
fail closed naming the missing surface.

## Result

_Not started._
