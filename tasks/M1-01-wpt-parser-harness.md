---
id: M1-01
title: WPT parser harness and compliance baseline (spiral-fmt)
status: todo
branch:
agent:
depends_on:
  - M0-03
owns:
  - tests/parser-wpt/
  - crates/spiral-fmt/tests/
accept:
  - "Harness runs html5lib-tests tokenizer + tree-construction fixtures against spiral_fmt::parse_html"
  - "Harness prints pass percentages per subset and exits non-zero on regression vs the committed baseline"
  - "Baseline percentages recorded in STATE.md by the orchestrator"
---

# M1-01 — WPT parser harness and baseline

The June blueprint (`docs/architecture/wpt-integration.md`, archived)
described this harness but it was never built; `tests/` holds only a
`.gitkeep` today.
Build the smallest honest version: a dev-only runner crate under
`tests/parser-wpt/` consuming vendored html5lib-tests JSON fixtures
(tokenizer.dat / tree-construction `.dat` files), reporting per-subset
pass rates for `spiral-fmt`. html5ever may be used **dev-only** as an
oracle for fixture format questions; it does not enter shipped code.

The deliverable is the baseline number and the failure clusters it
reveals — M2 parser work is ordered by those clusters, not by intuition.
