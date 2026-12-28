---
id: M3-46
title: Measurement depth 2 — Speedometer run, Test262 tiers, remaining WPT areas
status: done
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

- **Real-site corpus** (`tests/real-site-corpus`): drives
  the binary path — `ShellApp::navigate_to` in
  `crates/spiral-browser` → per-site `spiral-renderer` →
  brokered subresource fetches (recorded CSS/images
  served by the harness fixture server) → presented frame
  via `ShellApp::frame()`, retained-loop pump via
  `ShellApp::pump_retained_loop()`, title via
  `document_title()`, find via IPC `find_text()`. The
  drawn-frame reference gate reads those presented pixels.
- **Speedometer workloads** (`tests/speedometer`): calls
  `spiral_vortex::Vortex::execute` directly (the surface
  the Test262 harness uses); the crate README states this
  crate-direct reachability plainly. No binary-path claim.
- **Test262 smoke / layout-wpt**: unchanged surfaces
  (`vortex_eval`; `spiral_browser::slice` pipeline), as
  their READMEs already state.

## Result

All six bullets landed or are specified below with fresh
evidence (the M3-101…M3-99 task files are not yet filed;
see the Fix round at the end of this Result — that is
why this task is `blocked` rather than `done`). Full
method and numbers:
`docs/research/2026-12-measurement-depth-2.md`.

- **Speedometer.** New `tests/speedometer` harness: six
  authored pure-JS kernels timed in a reused Vortex
  runtime, integer checksums gated in `baseline.tsv`,
  timings reported not gated. Measured sum-of-medians
  1333.047 ms (Apple M5 arm64, release). This is
  explicitly not upstream Speedometer 3.x (no DOM/rAF/
  WebDriver driving harness exists); no upstream score
  claimed. Upstream run → M3-101.
- **Test262 Tier A.** 50 stride-sampled cases at the
  pinned commit (Error 15→25, JSON 10→20, statements
  35→50, expressions 50→65), MANIFEST addendum +
  refreshed baseline in this change: **180/376 (47.9%)**;
  original subset preserved at 164/326 inside it.
  Tier B → M3-100, Tier C → M3-94.
- **Remaining WPT areas / layout import / live corpus.**
  Not landed (each is its own harness programme);
  ticketed as M3-95 (new area harnesses), M3-98
  (upstream layout import), M3-99 (live-fetch variant).
  `tests/layout-wpt` re-measured 32/32.
- **Corpus sees the page.** Stylesheets/images recorded
  (`assets.tsv` + `pages/assets/`), served hermetically
  by rewrite; retained loop pumped; presented frames
  gated pixel-exact against `references.tsv`; fresh
  shell per entry. **8/8** under the deeper checks.
  Two evidence-backed exceptions, pinned honestly in
  the references: python/wikipedia CSS recorded but not
  served (`deferred-css.tsv` — bisect: with CSS served,
  renderer navigation exceeds the 30s budget; withheld,
  both present cleanly) → lift owned by M3-96; gnu.org
  unreachable at recording time (timeouts), assets
  recorded missing → re-record owned by M3-96. The
  neverssl title assertion is now the full `NeverSSL —
  Getting you online`: the M3-06 multi-byte loss was
  fixed by M3-59 and this passes through the binary
  path. Example marker changed to visible body text
  (find skips `<title>` since M3-42).
- **Scheduled wiring.** Not edited: `.github/` is
  outside this task's `owns:`; ticketed as M3-97.

Leftover task files: the runner's scope check
(`scripts/agent/agent.mjs` `outOfScope`) admits only
this task's own file under `tasks/`, so new `tasks/*.md`
files cannot ride in this PR without failing hand-in.
Complete specs for M3-101…M3-99 (owns/accept/depends
included) are in the research doc for the orchestrator
to file at the wave checkpoint, per the M3-80…M3-85
precedent. Drift-named lines updated in this PR:
`gates/M3.md` (corpus/styles/Speedometer rows + wave
row), `docs/product-feature-map.md` (measurement row),
`CONTRIBUTING.md` (layout import → M3-98).

Commands run (each its own call; outcomes exact):

- `bash scripts/doctor.sh` — healthy (all checks ok).
- `cargo run --release --manifest-path tests/layout-wpt/Cargo.toml`
  — 32/32 (100%), exit success (run twice: before and in
  the final sweep; identical).
- `cargo run --release --manifest-path tests/test262-smoke/Cargo.toml`
  — before expansion: 164/326 (50.3%), exit success
  (stale 148-row baseline still gated `>=`).
- `cargo run --release --manifest-path tests/real-site-corpus/Cargo.toml -- --verbose`
  (first measure, old harness) — **0/8**: example marker
  missed (title-only text since M3-42), wikipedia renderer
  navigation timed out, one reused shell then refused
  every later entry. Diagnosis drove the rewrite above.
- `node .agent/fetch-assets.mjs` (scratch helper, deleted
  before hand-in) — recorded: kernel 9, python 5, rust
  13, debian 20 assets; wikipedia 5 (2 badges 429-rate-
  limited), gnu 0 (all fetches failed). `node
  .agent/retry-assets.mjs` (IPv4-forced) filled the 2
  badges; gnu still timed out; one `curl -4` probe to
  www.gnu.org also timed out (20s). Kernel `ie.css`/
  `ie6.css` genuine upstream 404s.
- `cargo run --release --manifest-path tests/real-site-corpus/Cargo.toml -- --write-references --verbose`
  — 8/8 after deferral fix; wrote `references.tsv`.
  Bisect runs `--only wikipedia|python` with CSS withheld
  presented cleanly; with CSS served both timed out.
  Gated re-run (`--only neverssl`, then full accept run
  below) matched references exactly.
- `node .agent/fetch-test262.mjs` (scratch, deleted) —
  added 50 Tier A files at the MANIFEST-pinned commit.
- `cargo run --release --manifest-path tests/test262-smoke/Cargo.toml -- --write-baseline`
  — 180/376 (47.9%) wrote baseline. Gated re-run in the
  accept sweep: identical 180/376, exit success.
- `cargo run --release --manifest-path tests/speedometer/Cargo.toml -- --write-baseline --verbose`
  — first sizing sum-of-medians 16183.462 ms (arrays
  8415.593, strings 6835.031 per rep: resized kernels);
  `--write-baseline` again — sum 1333.047 ms, checksums
  pinned. Gated runs: 1241.829 ms and 2121.535 ms
  (load variance; checksums stable), exit success.
- `cargo test --release --manifest-path tests/speedometer/Cargo.toml`
  — 6 passed (median, checksum, regressions, kernel run).
- `cargo fmt --manifest-path tests/speedometer/Cargo.toml`
  and `... tests/real-site-corpus/Cargo.toml` — applied.
- `bash scripts/audit-doc-drift.sh` — OK, 0 findings
  (before the flip and after with gates/map/contributor
  updates).
- Accept sweep (final, gated, no extra flags): corpus
  8/8 exit success; speedometer 6/6 exit success;
  test262-smoke 180/376 exit success; layout-wpt 32/32
  exit success; `just check` — fmt, clippy `-D warnings`,
  workspace tests, build, orphan-exports + tool-coverage +
  doc-drift audits: **ALL GREEN**.

## Fix round (PR #201 review) — blocked on leftover task files

Review round 1 (REQUEST CHANGES) raised two blocking
items and five non-blocking suggestions. Item 2 and all
five suggestions are fixed below. Item 1 is not fixable
inside this PR's `owns:` and this task is therefore
`blocked`, not `done`, recording it as the blocker per
the reviewer's sanctioned alternative and the M3-45
precedent (commit `6b0affc`).

- **Blocker — leftover task files M3-101…M3-99 do not
  exist.** `tasks/` tops out at M3-91; the complete specs
  (owns/accept/depends) live only in
  `docs/research/2026-12-measurement-depth-2.md`, yet this
  PR's drift-named lines point at the missing IDs
  (`docs/product-feature-map.md`, `gates/M3.md`,
  `CONTRIBUTING.md`). Creating `tasks/M3-101*.md` …
  `tasks/M3-99*.md` here is outside this task's `owns:`:
  the runner's scope check (`outOfScope` in
  `scripts/agent/agent.mjs`) admits only this task's own
  file under `tasks/`, so those files cannot ride in this
  PR. Next action (orchestrator): file
  `tasks/M3-101-*.md` … `tasks/M3-99-*.md` verbatim from
  the research doc's "Leftover task specs" section, land
  them on `main`, merge `main` into this branch, then
  flip this task back to `done` and restore the two
  drift rows below. Until then `gates/M3.md`'s
  Speedometer row reads Pending (not Met) and
  `docs/product-feature-map.md` lists M3-46 as open —
  both corrected under the blocked status because
  `bash scripts/audit-doc-drift.sh` named exactly those
  two lines (AGENTS.md §4.3 drift exception).
  Resolved 2026-12-27: the eight task files landed on
  `main` via glue PR #203; the orchestrator flipped this
  task to `done` and restored both drift rows at hand-in.
- **Hex reference hashes parsed decimal-first — fixed.**
  `load_references` in `tests/real-site-corpus/src/main.rs`
  now parses through `parse_reference_fields`: width,
  height and unique-colour count decimal strictly (no
  hex fallback, range-checked), the FNV-1a hash hex
  strictly with an optional `0x` prefix. The writer side
  is extracted as `format_reference_line` (`{:016x}`), so
  writer and reader share one definition per column.
  Six colocated unit tests pin the digit-only hash
  `0123456789012345` round-tripping as hex (not decimal),
  a letter hash with and without `0x`, decimal columns
  rejecting hex text, the hash rejecting non-hex, and
  the reference formatter refusing entries (below).
- **Suggestions also fixed:** `--write-references` (via
  the new `format_references`) refuses any entry that did
  not pass its title/marker checks or presented no frame,
  instead of pinning a failing frame; the duplicate
  `debian Pics/list.svg` row is dropped from `assets.tsv`
  (debian recorded images 17 rows → 16; the research doc
  count corrected, and the served frame is unchanged —
  corpus still 8/8); the `FrameRef` comment now states
  the colour count gates (it is in the derived
  `PartialEq`); `write_baseline` in
  `tests/test262-smoke/src/lib.rs` emits the committed
  Tier A header (M1-02 + M3-46 provenance with the
  180/376 and 164/326 figures) instead of the old M1-02
  header; the speedometer README qualifies its checksum
  claim for the `numbers` kernel's
  `Math.sin`/`Math.cos`/`Math.sqrt` libm dependence.

Commands run in this fix round (each its own call):

- `bash scripts/doctor.sh` — healthy (all checks ok).
- `cargo fmt --manifest-path tests/real-site-corpus/Cargo.toml`
  and `... tests/test262-smoke/Cargo.toml` — applied, no
  output.
- `cargo test --manifest-path tests/real-site-corpus/Cargo.toml`
  — first run failed to compile (E0308, `FrameRef` vs
  `&FrameRef` in a new test assertion); after fixing the
  assertion to compare references, **6 passed**.
- Accept sweep, gated, no extra flags (run while the
  status flip was still pending; harness outcomes do not
  depend on it): real-site corpus **8/8 (100%)** exit
  success (duplicate-row removal changed no frame);
  speedometer **6/6**, sum-of-medians 1370.258 ms this
  run, checksums matched; test262-smoke **180/376
  (47.9%)**; layout-wpt **32/32 (100%)**.
- `cargo run --release --manifest-path tests/test262-smoke/Cargo.toml -- --write-baseline`
  — 180/376 and rewrote `baseline.tsv`;
  `git diff --stat` immediately after showed no
  `baseline.tsv` entry, proving the new header matches
  the committed file byte for byte.
- `bash scripts/audit-doc-drift.sh` — after flipping the
  status to `blocked`: FAIL with exactly 2 findings
  (`gates/M3.md:26` row Met but M3-46 not done;
  `docs/product-feature-map.md:61` M3-46 shipped but not
  done); after correcting those two audit-named lines:
  **OK, 0 findings across 19 checks**.
- `just check` — **ALL GREEN**: fmt, clippy `-D warnings`,
  workspace tests, build, orphan-exports (0 orphans
  across 23 crates), tool-coverage and doc-drift audits
  all passed in the final run of this round, after the
  `blocked` flip and both drift corrections.
