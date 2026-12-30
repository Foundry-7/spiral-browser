---
id: M3-96
title: CSS cost — lift corpus deferrals, re-record gnu.org
status: claimed
branch: task/M3-96
agent: opencode/openrouter/~deepseek/deepseek-flash-latest
depends_on:
  - M3-46
owns:
  - crates/spiral-fmt/
  - crates/spiral-gyre/
  - tests/real-site-corpus/
  - docs/research/
  - tasks/M3-96-css-cost-corpus-deferrals.md
  - CHANGELOG.md
accept:
  - "cargo run --release --manifest-path tests/real-site-corpus/Cargo.toml"
  - "just check"
---

# M3-96 — CSS cost: lift corpus deferrals, re-record gnu.org

Filed verbatim from `docs/research/2026-12-measurement-depth-2.md`.

Profile why python's ~514KB linked sheets and wikipedia's
~60KB inline sheet exceed the 30s renderer navigation
budget (bisect evidence in the research doc); fix the CSS
parse/cascade cost, lift `deferred-css.tsv` rows, re-record
gnu.org assets when reachable, regenerate
`references.tsv`. Gate M3's styles row closes here and at
M3-69.

## Reachability

`tests/real-site-corpus` run with the deferral rows lifted
(corpus still 8/8 with recorded CSS applied, not deferred);
before/after timings in the Result.

## Result

_Not started._
