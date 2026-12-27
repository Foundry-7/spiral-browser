---
id: M3-98
title: Upstream WPT layout reftest import
status: todo
branch:
agent:
depends_on:
  - M3-46
owns:
  - tests/layout-wpt/
  - tasks/M3-98-upstream-layout-wpt-import.md
  - CHANGELOG.md
accept:
  - "cargo run --release --manifest-path tests/layout-wpt/Cargo.toml"
  - "just check"
---

# M3-98 — Upstream WPT layout reftest import

Filed verbatim from `docs/research/2026-12-measurement-depth-2.md`.

Import upstream WPT reftest pairs at scale into
`tests/layout-wpt` (provenance manifest like
test262-smoke's), baseline-gated; authored cases stay.
Renderer-dependent cases that the slice pipeline cannot
express are counted as an explicit unsupported set, not
silently dropped.

## Reachability

`tests/layout-wpt` run publishes the imported baseline
count alongside the authored cases.

## Result

_Not started._
