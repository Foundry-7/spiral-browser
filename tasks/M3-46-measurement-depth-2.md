---
id: M3-46
title: Measurement depth 2 — Speedometer run, Test262 tiers, remaining WPT areas
status: claimed
branch: task/M3-46
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on:
  - M3-05
  - M3-06
  - M3-09
  - M3-45
  - M3-71
  - M3-52
  - M3-57
owns:
  - tests/
  - docs/research/
  - docs/decisions/
  - tasks/M3-46-measurement-depth-2.md
accept:
  - "cargo run --release --manifest-path tests/real-site-corpus/Cargo.toml"
  - "cargo run --release --manifest-path tests/speedometer/Cargo.toml"
  - "cargo run --release --manifest-path tests/test262-smoke/Cargo.toml"
  - "cargo run --release --manifest-path tests/layout-wpt/Cargo.toml"
  - "just check"
---

# M3-46 — Measurement depth 2

Leftover of M3-06 (its Result records the split). M3-06
landed the real-site corpus (snapshot form) and the
authored layout reftests, and deferred the rest
explicitly (`docs/research/2026-12-measurement-closure.md`).
This task owns the remainder, in roughly this order:

- **Speedometer, actually measured.** Needs the retained
  event loop (M3-71) plus M3-45's modules/selectors and a driving
  harness; publish the number with machine and method in
  `gates/M3.md` (ADR 0011's NOT MEASURED closes here, or
  is re-deferred with fresh evidence).
- **Test262 expansion tiers** per the closure doc's
  staging: Tier A statements/expressions + Error/JSON,
  Tier B Math/Number/String/Object/Array depth, Tier C
  feature-gated areas after M3-09/M3-45 prerequisites.
  Each tier: vendored cases + refreshed baseline in the
  same change.
- **Remaining WPT areas** as baseline-gated standalone
  harnesses like `parser-wpt`: css-cascade/css-variables,
  `url/`, http-state/csp/security-policy, storage
  subsets; plus upstream layout reftest import into
  `tests/layout-wpt` at scale, and the live-fetch
  variant of the real-site corpus. Unreachable address
  families no longer block it: M3-07 races addresses.
- **A corpus check that sees the page.** A site passes today
  when a frame arrives, its title matches and find-in-page
  finds a word, so all 8 pass with no stylesheets or images.
  Record the stylesheets and images (M3-51, M3-52) with
  each snapshot and compare the drawn page with a reviewed
  reference. Gate M3 requires this.
- **Scheduled wiring**: run the corpus and layout
  harnesses in `.github/workflows/scheduled.yml`
  alongside parser-wpt/Test262 (informational tier).
- **Title text loss observed by the corpus** (M3-06
  review): the neverssl snapshot's `<title>` bytes are
  intact (`NeverSSL — Getting you online`), but the
  renderer-reported title drops the `G` after the em
  dash (`NeverSSL —etting…`). Parser/tokeniser title
  extraction around multi-byte characters needs a look.

## Reachability

Harnesses drive the binary path (shell navigate →
renderer) wherever the measured feature lives there; a
harness that calls a crate directly says so in its README
(the M3-06 Reachability rule, unchanged).

## Result

_Not started._
