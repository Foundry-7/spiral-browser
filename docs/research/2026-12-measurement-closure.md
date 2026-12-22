# Measurement closure (M3-06) — corpus, layout reftests, Speedometer deferral, Test262 staging

- **Date:** 2026-12-22
- **Machine:** Apple M5 (arm64), release profile for harness runs
- **Task:** M3-06 (wave I-5; closes the M2 measurement debt
  recorded in ADR 0011 and `gates/M2.md`)

## Real-site corpus: 8/8 (100%)

`tests/real-site-corpus` drives the windowed shell path
(navigate → per-site renderer → broker → frame, plus IPC
find) against recorded snapshots of eight real sites,
served from its own loopback fixture server. An entry
passes when a frame presents, the renderer-reported title
contains the expected substring, and in-page find locates
the expected marker in the renderer's DOM.

| Site (snapshot source) | Title check | Marker | Result |
|---|---|---|---|
| example.com | Example Domain | Example Domain | pass |
| wikipedia.org | Wikipedia | Wikipedia | pass |
| gnu.org | GNU | Free Software | pass |
| kernel.org | Linux Kernel Archives | Linux Kernel | pass |
| python.org | Python | Python | pass |
| rust-lang.org | Rust Programming Language | Rust | pass |
| debian.org | Debian | Debian | pass |
| neverssl.com | NeverSSL | NeverSSL | pass |

**Published pass rate for this corpus: 8/8 (100%).** That
is a claim about these eight snapshots through the binary
path on this date — not about arbitrary websites, subresource
loading (stylesheets/images are not loaded yet), or live
fetching. Per-site outcomes are frozen in
`tests/real-site-corpus/baseline.tsv`; the harness exits
non-zero below baseline.

Why snapshots rather than live fetches: the first form of
the harness fetched live, and on this machine every
external fetch through Spiral timed out. Diagnosis
(2026-12-22): this network has no IPv6 route; public
resolvers return AAAA first (Python `getaddrinfo` +
connect: v6 `timed out`, v4 `OK`); Spiral's dialler tries
addresses sequentially, spending the request timeout on
the unreachable family. Live fetching is also
non-deterministic run-to-run. Snapshots are hermetic and
CI-runnable; live fetching returns in M3-46 once dialling
is robust to unreachable families. (`w3.org` refused the
snapshot fetch with a bot challenge and was replaced by
`debian.org`.)

## Layout reftests: 25/25 (100%)

`tests/layout-wpt` runs authored WPT-style reftest pairs
(`test.html`/`ref.html`) through the slice pipeline
(parse → Gyre layout → paint → software raster) and
requires exact pixel equality. The 25 cases cover block
stacking/margin collapsing/padding/percentage sizing,
inline wrapping and text alignment, flex row/column/
wrap/grow/justify/align, grid tracks/fr/gap, floats and
clear, absolute/fixed/relative/sticky positioning,
inline-block rows, nested padding and `display:none` —
all passing on the first measured run (two references
were corrected during authoring: forced-break inline
lines and an absolute-positioned nested ref). This is an
authored subset in the WPT reftest format, not the
upstream WPT layout suite; importing upstream cases at
scale is M3-46 work. Baseline:
`tests/layout-wpt/baseline.tsv` (25/25).

## Speedometer: explicit deferral (not measured)

ADR 0011 recorded Speedometer as NOT MEASURED. It stays
not measured, deliberately: Speedometer 3.x needs ES
modules, a retained event loop with timers/rAF across
frames, live DOM query/selector APIs, and a WebDriver-class
driving harness — respectively M3-45 (modules, retained
loop, selectors), M3-45 (input dispatch), and M3-05
(WebDriver BiDi). Building a partial runner now would
measure the harness's absence, not the engine. M3-46 owns
the real run once its prerequisites land; until then no
Speedometer number is claimed anywhere.

## Test262 expansion staging (from the smoke baseline)

Current smoke subset (`tests/test262-smoke/baseline.tsv`):
**148/326 (45.4%)**. Per-area gaps, largest first:

| Area | Passed |
|---|---|
| language/expressions | 16/50 |
| language/statements | 10/35 |
| built-ins/Math | 9/25 |
| built-ins/Number | 9/25 |
| built-ins/String | 10/25 |
| built-ins/Object | 14/25 |
| built-ins/Array | 22/35 |
| built-ins/Error | 1/15 |
| built-ins/JSON | 6/10 |
| language/literals | 9/15 |
| language/global-code | 4/10 |
| language/types | 17/20 |
| built-ins/Boolean | 5/15 |
| language/identifiers | 5/10 |
| language/keywords | 10/10 |
| language/source-text | 1/1 |

Expansion tiers for M3-46, staged by cluster as the task
requires: **Tier A** — statements/expressions semantics
plus Error/JSON depth (pure engine semantics, no new
platform surface; cheapest measured wins). **Tier B** —
Math/Number/String/Object/Array depth. **Tier C** —
feature-gated areas (generators, Symbol, BigInt, modules)
after M3-09 (JS depth) and M3-45 (platform surface) land
their prerequisites. Each tier lands as added vendored
cases in the smoke harness with its baseline refreshed in
the same change; no percentage is quoted for an area
before its cases run.

## Remaining M3-06 goal items → M3-46

The task goal also listed WPT harnesses for css-cascade/
css-variables, `url/`, http-state/csp/security-policy and
storage subsets, plus wiring the new harnesses into the
weekly scheduled workflow. Those are filed as M3-46
(measurement depth 2) together with the Speedometer run,
Test262 tiers, upstream layout-case import, and the
live-fetch corpus variant.
