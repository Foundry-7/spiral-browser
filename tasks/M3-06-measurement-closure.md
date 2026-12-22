---
id: M3-06
title: Measurement closure — Speedometer + WPT harnesses
status: done
branch: task/M3-06
agent: opencode/muse-ember-1.1
depends_on:
  - M3-01
owns:
  - tests/
  - crates/spiral-browser/
  - docs/research/
  - docs/decisions/
  - tasks/M3-06-measurement-closure.md
accept:
  - "cargo run --release --manifest-path tests/real-site-corpus/Cargo.toml"
  - "cargo run --release --manifest-path tests/layout-wpt/Cargo.toml"
  - "just check"
---

# M3-06 — Measurement closure — Speedometer + WPT harnesses

Close the M2 measurement debt: (1) Speedometer harness + recorded baseline on this machine (needs the M3-01 windowed shell; ADR 0011's NOT MEASURED becomes a number or an explicit permanent deferral with reason); (2) WPT harnesses that do not exist yet — layout reftests, css-cascade/css-variables, url/, http-state/csp/security-policy, storage subsets — each landing as baseline.tsv-gated standalone harnesses like parser-wpt; (3) Test262 expansion beyond the 326-case smoke subset, staged by failure cluster. No percentage is claimed for any area before its harness lands.

## Reachability

Harnesses drive the binary path (shell navigate → renderer after M3-19) wherever the measured feature lives there; a harness that calls a crate directly says so in its README. The real-site corpus harness is the M3 gate's "named corpus with a published pass rate" (gates/M3.md). Numbers go into gates/M3.md and STATE.md at the orchestrator's checkpoint.

## Result

Done 2026-12-22 (wave I-5). Method, numbers and deferral
evidence: `docs/research/2026-12-measurement-closure.md`.

- **`tests/layout-wpt` (new):** 25 authored reftest pairs
  (block/margins/padding/percent, inline wrap, text-align,
  flex row/column/wrap/grow/justify, grid tracks/fr/gap,
  float+clear, absolute/fixed/relative/sticky,
  inline-block, nested padding, display:none) rendered
  through `render_html_frame` and pixel-compared.
  **25/25 (100%)**, baseline-gated in `baseline.tsv`
  (parser-wpt conventions: `--write-baseline`, `--verbose`
  with diff bounding boxes). Measures the slice pipeline
  directly — stated in the crate README.
- **`tests/real-site-corpus` (new):** eight recorded
  real-site snapshots (example.com, wikipedia.org, gnu.org,
  kernel.org, python.org, rust-lang.org, debian.org,
  neverssl.com) served loopback and driven through the
  shell→renderer→broker binary path; pass = frame
  presented + expected title + in-page find marker.
  **8/8 (100%)**, baseline-gated. Live fetching was
  implemented first and abandoned on evidence: every
  external fetch timed out on this machine (no IPv6
  route; sequential dialling spends the budget on the
  unreachable family — reproduced outside Spiral), and
  snapshots are hermetic/CI-runnable regardless.
- **Speedometer: explicit deferral.** Not measured:
  needs M3-45 platform surface (modules, retained loop,
  selectors) and an M3-05-class driving harness. Recorded
  in the research doc; `gates/M3.md` row re-owned to
  M3-46. No number claimed.
- **Test262 expansion: staged, not landed.** Closure doc
  analyses the smoke baseline by area (148/326) and
  tiers the expansion (A: statements/expressions +
  Error/JSON; B: Math/Number/String/Object/Array;
  C: feature-gated after M3-09/M3-45). Owned by M3-46.
- Commands (exact): `cargo run --release
  --manifest-path tests/layout-wpt/Cargo.toml` — TOTAL
  25/25, exit 0. `cargo run --release --manifest-path
  tests/real-site-corpus/Cargo.toml` — TOTAL 8/8, exit 0
  (the harness builds the renderer itself when none is
  found; see review bullet below). `just check` —
  ALL GREEN on the final tree. `bash scripts/doctor.sh`
  healthy at claim time.
- Review round 1 (cross-vendor REQUEST CHANGES; one
  blocker): the corpus harness now builds
  `spiral-renderer` itself when none is found, so the
  accept command works from a clean tree (verified:
  both profile binaries deleted, exact accept command
  auto-builds and exits 0 at 8/8). Also corrected: the
  stale layout-number line in `docs/architecture.md`,
  the debian snapshot's CodeQL-autofix edit now noted
  in the corpus README, and the Speedometer
  prerequisite mapping in the research doc. The
  neverssl title `G`-loss is filed in M3-46.
- Deviations: `tasks/M3-46-*.md` filed in this PR for
  the leftovers below (ADR 0033 leftover rule; outside
  this task's `owns:` by necessity). `gates/M3.md` rows
  corrected under the doc-drift exception.
- Left over → **M3-46**: Speedometer run; Test262
  expansion tiers; WPT harnesses for css-cascade/
  css-variables, `url/`, http-state/csp/security-policy
  and storage subsets; upstream layout-case import;
  live-fetch corpus variant (needs dial robustness to
  unreachable address families); scheduled-workflow
  wiring for the new harnesses.
