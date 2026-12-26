# Measurement depth 2 (M3-46) — workload timings, drawn-page corpus, Test262 Tier A

- **Date:** 2026-12-27
- **Machine:** Apple M5 (arm64), release profile for harness runs
  (`Darwin 27.0.0 RELEASE_ARM64_T8142`)
- **Task:** M3-46. Closes the M3-06 deferrals recorded in
  `docs/research/2026-12-measurement-closure.md` where
  evidence allows; the remainder is ticketed below with
  fresh evidence (specs M3-92…M3-99, filed by the
  orchestrator at the wave checkpoint — the headless
  runner's `owns:` check admits only a task's own file
  under `tasks/`, so follow-up task files cannot ride in
  this PR; see the task Result).

## Speedometer: workload baseline measured (upstream suite still deferred)

New harness `tests/speedometer`: six authored pure-JS
kernels in Speedometer shapes (numbers, strings, arrays,
JSON, TodoMVC-shaped model, object graph), each timing
repetitions in one reused Vortex runtime and verifying an
integer checksum against `baseline.tsv`. Timings are
reported, never gated (machine variance); checksums are
gated on any machine. This is **not** upstream
Speedometer 3.x — that suite needs a live DOM,
`requestAnimationFrame`, and WebDriver-class driving; the
BiDi subset (M3-05) refuses `script.evaluate`, and no
harness runs the suite end to end. No upstream score is
claimed. ADR 0011's flat NOT MEASURED becomes: Vortex
throughput on Speedometer-shaped work measured as below;
the upstream run is spec M3-92.

First sizing (5000-element arrays, 3000-part strings)
measured 8.4s / 6.8s per repetition; kernels were resized
(1000 / 600) so the gate stays fast, checksums regenerated
in the same change. Measured medians (write-baseline run,
medians of 5 after one warmup):

| Kernel | Median ms | Min ms | Checksum |
|---|---|---|---|
| arrays | 217.028 | 213.542 | 6010608 |
| json | 27.501 | 26.606 | 29017985 |
| numbers | 31.373 | 30.755 | 246993033 |
| objects | 30.273 | 30.063 | 674287 |
| strings | 242.453 | 221.981 | 671922784 |
| todo-model | 784.419 | 769.679 | 20297850 |
| **Sum of medians** | **1333.047** | | |

A gated re-run minutes later summed to 1241.829 ms
(todo-model 710.061 ms that run); a third run under load
summed to 2121.535 ms — medians move with machine load,
which is why timings are reported rather than gated. Command:
`cargo run --release --manifest-path tests/speedometer/Cargo.toml`.

## Real-site corpus: the check now sees the drawn page

`tests/real-site-corpus` still drives the binary path
(shell navigate → per-site renderer → broker → frame,
IPC find), with four deepenings:

1. **Recorded subresources.** Stylesheets and images for
   the eight snapshots are recorded in `assets.tsv` +
   `pages/assets/<site>/` (fetched 2026-12-27 with a
   browser user-agent, redirects followed, 2 MiB cap per
   asset). The fixture server rewrites each recorded URL
   in the served HTML to its loopback path; scripts
   rewrite to fast 404s (never recorded, as before).
   Recorded vs served (final measured run): example
   css 0 / images 0 (inline only); wikipedia images 7/7;
   gnu 0/0 (see misses); kernel css 1, images 8, served
   9 ok; python css 4 (deferred, below), images 1/1;
   rust css 4, images 9, served 13 ok; debian css 4,
   images 17, served 19 ok (one duplicate reference);
   neverssl inline only. Second-order CSS references
   (`@import`, CSS backgrounds) are not recorded and 404
   quickly against the loopback origin (kernel
   `normalize.css`, debian `debian.css` observed).
2. **Drawn-page references.** After first paint the
   harness pumps the retained loop (M3-71), then requires
   title, find, **and** exact frame identity (1024×740,
   FNV-1a over RGBA, distinct-colour count) against
   `references.tsv`. Each entry runs in a fresh
   `ShellApp`, so one wedged navigation cannot refuse all
   later entries (the pre-M3-46 harness reused one shell
   and failed 0/8 in the sandbox after wikipedia timed
   out). References measured 2026-12-27:

   | Site | Unique colours | FNV-1a |
   |---|---|---|
   | example | 225 | c47426c2a41dcb20 |
   | wikipedia | 642 | c8f8aebcf812c55b |
   | gnu | 2312 | 904c4303f901d88a |
   | kernel | 149 | 47a6878070f399a2 |
   | python | 1671 | 3a2ebea3166c2a94 |
   | rust | 865 | b5ad116b24e84dad |
   | debian | 738 | 1fd84637f69d1083 |
   | neverssl | 426 | 5fc3c40cc8ab5a75 |

   **Corpus: 8/8** under the deeper checks.
3. **Deferred CSS (python, wikipedia).** Serving their
   recorded stylesheets blows the renderer's 30-second
   navigation budget on this machine (python: ~514KB
   linked sheets; wikipedia: ~60KB inline sheet). Bisect
   evidence: with CSS withheld both pages present
   cleanly (titles correct, images drawn); with CSS
   served both return `renderer navigation timed out`.
   The sheets stay recorded on disk; `deferred-css.tsv`
   withholds them from serving so the corpus stays
   hermetic and deterministic, and the drawn references
   pin exactly that reality. Lifting the deferral is
   spec M3-96 (engine CSS cost in `spiral-fmt`/`spiral-gyre`,
   outside this task's `owns:`).
4. **Recording misses.** `gnu.org` was unreachable from
   this machine on 2026-12-27 (connection timeouts over
   IPv4 and default families, one transient 403 probe) —
   gnu's css/images are recorded as missing and its
   reference pins the unstyled page (text and find still
   pass). Re-recording is part of M3-96. `kernel.org`
   `ie.css`/`ie6.css` are genuine upstream 404s. Two
   wikipedia badges initially returned 429 and recorded
   cleanly on retry.

Two corpus-content fixes ride along, both measured:
the neverssl title assertion is now the full
`NeverSSL — Getting you online` — the multi-byte title
loss M3-06 observed was fixed by M3-59, and the corpus
entry is its binary-path regression check (passes). The
example marker changed from `Example Domain` (title-only
text; find-in-page has skipped hidden text including
`<title>` since M3-42, so the check correctly found 0)
to visible body text, `documentation examples`.

## Test262 Tier A expansion: 180/376

Fifty cases added at the MANIFEST-pinned upstream commit
by the M1-02 stride method (sorted list, already-vendored
excluded, no outcome peeking; provenance in the MANIFEST
addendum): Error 15→25, JSON 10→20, statements 35→50,
expressions 50→65. Measured (`--write-baseline`, then
gated):

| Area | Before (326 subset) | After (376) | Added passes |
|---|---|---|---|
| built-ins/Error | 1/15 (2/15 by M3-09) | 2/25 | 0/10 |
| built-ins/JSON | 6/10 (7/10) | 11/20 | 4/10 |
| language/statements | 10/35 | 17/50 | 7/15 |
| language/expressions | 16/50 | 21/65 | 5/15 |
| **Total** | **164/326 (50.3%)** | **180/376 (47.9%)** | **16/50** |

(Left column shows the M1-02 baseline then the M3-09
measurement; Error depth at 8% is the honest Tier A gap.)
The original 326 cases are unchanged files on an unchanged
engine, so their 164/326 stands inside the new total.
Tier B (Math/Number/String/Object/Array) and Tier C
(feature-gated) are specs M3-93/M3-94.

## Layout reftests: 32/32 stands

`tests/layout-wpt` re-measured at 32/32 (100%) by the
accept command. Upstream WPT layout import at scale
remains spec M3-98; the parser WPT harness was not
re-run by this task (851/1513 carried).

## Disposition of the M3-46 bullets

| Bullet | Outcome |
|---|---|
| Speedometer actually measured | Workload baseline measured above; upstream suite → M3-92 |
| Test262 tiers | Tier A landed (180/376); B → M3-93, C → M3-94 |
| Remaining WPT areas + upstream layout + live corpus | → M3-95 (new area harnesses), M3-98 (layout import), M3-99 (live variant) |
| Corpus check sees the page | Landed: recorded CSS/images, drawn references, retained-loop pump, 8/8; CSS deferral + gnu recording → M3-96 |
| Scheduled wiring | → M3-97 (`.github/` is outside this task's `owns:`) |
| Title text loss | Verified fixed by M3-59; corpus now asserts the full title |

## Leftover task specs (file at the wave checkpoint)

The runner's scope check admits only the claiming task's
own file under `tasks/` (`scripts/agent/agent.mjs`
`outOfScope`), so these specs live here for the
orchestrator to file verbatim as `tasks/<id>-<slug>.md`
(the M3-80…M3-85 precedent). IDs M3-92…M3-99 were free on
2026-12-27 (highest existing: M3-91).

### M3-92 — Upstream Speedometer suite run

- `depends_on: [M3-46]`
- `owns: [tests/]`
- Summary: vendor/run upstream Speedometer 3.x through a
  driving harness (DOM queries, rAF, timers across frames;
  BiDi or shell-pump driving), publish the suite score
  with machine and method, or re-defer with measured
  blockers per missing surface. No workload number may be
  presented as a Speedometer score meanwhile.
- `accept: ["cargo run --release --manifest-path tests/speedometer/Cargo.toml", "just check"]`
  (harness must run the vendored suite to completion or
  fail closed naming the missing surface).

### M3-93 — Test262 Tier B expansion

- `depends_on: [M3-46]`
- `owns: [tests/test262-smoke/]`
- Summary: stride-sampled additions for Math, Number,
  String, Object, Array (target +15…25 per area) at the
  pinned commit, MANIFEST addendum + refreshed baseline in
  the same change, per the closure doc staging.
- `accept: ["cargo run --release --manifest-path tests/test262-smoke/Cargo.toml", "just check"]`

### M3-94 — Test262 Tier C expansion

- `depends_on: [M3-46, M3-81, M3-80]`
- `owns: [tests/test262-smoke/]`
- Summary: feature-gated areas (generators/async,
  BigInt, modules, Symbol-keyed depth) vendored after
  their engine prerequisites land; harness unsupported-flag
  failures stay fail-closed and counted.
- `accept: ["cargo run --release --manifest-path tests/test262-smoke/Cargo.toml", "just check"]`

### M3-95 — Remaining WPT area harnesses

- `depends_on: [M3-46]`
- `owns: [tests/]`
- Summary: baseline-gated standalone harnesses like
  `parser-wpt` for css-cascade/css-variables, `url/`,
  http-state/csp/security-policy, and storage subsets;
  stage one harness per branch (`task/M3-95-<slug>`), each
  ending in a published baseline. No percentage quoted
  before its harness runs.
- `accept:` per branch to name its harness command plus
  `just check`.

### M3-96 — CSS cost: lift corpus deferrals, re-record gnu

- `depends_on: [M3-46]`
- `owns: [crates/spiral-fmt/, crates/spiral-gyre/, tests/real-site-corpus/, docs/research/]`
- Summary: profile why python's ~514KB linked sheets and
  wikipedia's ~60KB inline sheet exceed the 30s renderer
  navigation budget (bisect evidence in this doc); fix the
  CSS parse/cascade cost, lift `deferred-css.tsv` rows,
  re-record gnu.org assets when reachable, regenerate
  `references.tsv`. Gate M3's styles row closes here and
  at M3-69.
- `accept: ["cargo run --release --manifest-path tests/real-site-corpus/Cargo.toml", "just check"]`

### M3-97 — Scheduled wiring for corpus/layout/speedometer

- `depends_on: [M3-46]`
- `owns: [.github/workflows/, tests/]`
- Summary: run `real-site-corpus`, `layout-wpt`, and
  `speedometer` in `.github/workflows/scheduled.yml`
  (informational tier, TOTAL lines to the summary) beside
  parser-wpt/Test262. Outside M3-46's `owns:` by design.
- `accept: ["cargo run --release --manifest-path tests/real-site-corpus/Cargo.toml", "cargo run --release --manifest-path tests/layout-wpt/Cargo.toml", "cargo run --release --manifest-path tests/speedometer/Cargo.toml", "just check"]`

### M3-98 — Upstream WPT layout reftest import

- `depends_on: [M3-46]`
- `owns: [tests/layout-wpt/]`
- Summary: import upstream WPT reftest pairs at scale into
  `tests/layout-wpt` (provenance manifest like
  test262-smoke's), baseline-gated; authored cases stay.
  Renderer-dependent cases that the slice pipeline cannot
  express are counted as an explicit unsupported set, not
  silently dropped.
- `accept: ["cargo run --release --manifest-path tests/layout-wpt/Cargo.toml", "just check"]`

### M3-99 — Live-fetch corpus variant

- `depends_on: [M3-46]`
- `owns: [tests/real-site-corpus/]`
- Summary: opt-in live mode (`--live`) driving the same
  shell path against the real URLs (M3-07 address racing
  landed; gnu.org reachability re-probed at claim time);
  snapshot mode stays the gated default. Live results are
  reported, never baseline-gated (non-deterministic).
- `accept: ["cargo run --release --manifest-path tests/real-site-corpus/Cargo.toml", "just check"]`
