---
id: M3-101
title: Upstream Speedometer suite run
status: done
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

`tests/speedometer` now drives the shell/renderer path the suite
needs (`ShellApp::navigate_to` → per-site `spiral-renderer` → broker →
frame, retained-loop pumps, IPC `find_text` for probe markers). It
serves authored probe pages plus the vendored upstream Speedometer 3.x
runner entry (`tests/speedometer/upstream/`, pinned in
`upstream/MANIFEST.txt`), measures each required surface, attempts the
suite entry, and fails closed against `tests/speedometer/blockers.tsv`:
it prints the named blockers and exits 0 only while the measured set
matches the pinned deferral, and exits non-zero on any surface/entry
drift or if the entry initialises (asking for the full suite run rather
than a new deferral). No score is emitted. The M3-46 workload kernels
still call `spiral-vortex` directly and are labelled separately as a
workload baseline, not the suite. The orchestrator records the wave's
gate/state evidence; `gates/M3.md` and `STATE.md` are outside this
task's `owns:`.

## Result

Re-deferred with measured blockers per missing surface (the task's
second exit option); no Speedometer score is claimed and the M3-46
workload TOTAL remains explicitly not the suite.

### What changed

- `tests/speedometer/src/upstream.rs`: loopback fixture server for the
  vendored entry and probe pages, shell-path driver (fresh `ShellApp`
  per probe, retained-loop pumping, IPC `find_text` marker reads),
  surface report/baseline parse/format/compare, fail-closed blocker
  drift reporting, and colocated tests for the new public functions.
- `tests/speedometer/probes/`: authored probe pages measuring globals,
  async/event-loop surfaces, iframe behaviour, DOM geometry/style/event
  methods, and static/dynamic/top-level-await ES modules; each reports
  `SURF:<name>=ok|missing` markers plus a probe-ran canary.
- `tests/speedometer/upstream/`: upstream Speedometer 3.x runner entry
  vendored verbatim at commit
  `a9ba16a2e6536c0d0aa44d3af271154d96ba12d0` (`index.html`,
  `resources/`, suite lists, warmup page, `LICENSE`) with
  `MANIFEST.txt` recording provenance and the subset rationale. The
  ~104 MiB workload payloads are not vendored because the entry cannot
  initialise while the measured blockers are missing; the harness fails
  closed before any workload loads.
- `tests/speedometer/blockers.tsv`: pinned measurement of 61 surfaces
  plus `suite-entry`. The harness fails closed when the measured set
  drifts (new/missing/changed rows), and always rejects an initialised
  suite entry until the full vendored run is wired.
- `tests/speedometer/src/main.rs`, `src/lib.rs`, `Cargo.toml`,
  `Cargo.lock`, `README.md`: default `cargo run` now runs the workload
  kernels, then the upstream attempt; `--write-blockers` records a new
  measured baseline; README documents method, machine, blockers and the
  fail-closed contract.
- `docs/product-feature-map.md` (audit-named drift line, outside
  `owns:` per AGENTS.md §4): removed done M3-101 from the feature map's
  Open column after `scripts/audit-doc-drift.sh` flagged it.

### Measured result

2026-12-31, Apple M5 arm64 (macOS 27.0, Darwin 27.0.0
RELEASE_ARM64_T8142), release profile, through the shell/renderer path:
**25 surfaces ok, 36 surfaces missing, and the suite entry blocked**
(37 non-ok rows), and the vendored entry does not initialise (title
stays `Speedometer Next`; renderer stderr reports `resources/main.mjs`
failing to parse its dynamic `import`). Re-measured after merging
M3-10/M3-128: `localStorage` now measures `ok` via the merged storage
bindings, so the pinned baseline flipped from missing (24 ok / 37
missing) to ok (25 ok / 36 missing).

Blocked surfaces (per-surface rows in `blockers.tsv`):
`requestAnimationFrame`, `raf-callback`, `performance`,
`performance-mark-startTime`, `MessageChannel`,
`message-channel-message`, `ResizeObserver`, `URL`,
`URLSearchParams`, `Event`, `MouseEvent`, `KeyboardEvent`,
`WheelEvent`, `document-createEvent`, `document-elementFromPoint`,
`document-baseURI`, `window-innerWidth`, `window-location`,
`window-history`, `window-postMessage`, `dom-iframe`,
`iframe-contentDocument`, `iframe-onload`,
`iframe-contentWindow-body`, `dom-shadowRoot`,
`dom-getBoundingClientRect`, `dom-scrollIntoView`,
`dom-scroll-properties`, `dom-focus`, `dom-click`, `dom-dispatchEvent`,
`dom-style`, `dom-ownerDocument-defaultView`, `dom-firstChild`,
`es-module-dynamic-import`, `es-module-top-level-await`, and
`suite-entry`.

Present and pinned `ok`: DOM query/selectors/innerHTML/mutation
(`querySelector(All)`, `innerHTML`, `insertBefore`/`removeChild`,
`createElement`/`appendChild`/`setAttribute`, `textContent`, `body`),
`setTimeout`/`setInterval` including a timer firing after the load
budget through the retained loop, `fetch`, `structuredClone`,
`navigator`, `dom-value`, static ES modules with import/export, and
`localStorage` (cleared via merged M3-10).

### Commands run and outcomes

- `bash scripts/doctor.sh` — `doctor: healthy`.
- `cargo test --release --manifest-path tests/speedometer/Cargo.toml --lib` —
  12 passed, 0 failed.
- `cargo clippy --release --manifest-path tests/speedometer/Cargo.toml --all-targets -- -D warnings` —
  passed after replacing two pre-existing `report.clone()` test slices
  with `std::slice::from_ref(&report)` in `src/lib.rs`.
- `cargo run --release --manifest-path tests/speedometer/Cargo.toml -- --write-blockers --verbose` —
  exit 0; workload 6/6 checksums matched (`TOTAL 6/6`); wrote
  `tests/speedometer/blockers.tsv` (25 ok, 36 missing surfaces,
  `suite-entry` blocked; re-measured on merged main after M3-10).
- `cargo run --release --manifest-path tests/speedometer/Cargo.toml` —
  exit 0; workload checksums matched; `SPEEDOMETER UPSTREAM: NOT
  MEASURED — re-deferred`, 25 surface(s) ok, 37 blocked, no blocker
  drift, no score claimed.
- Re-baseline fix round on merged head: `cargo run --release
  --manifest-path tests/speedometer/Cargo.toml -- --write-blockers` —
  wrote 25 ok / 36 missing / 1 blocked (`localStorage` now ok); plain
  run exit 0 with no drift; `--lib` 12 passed; `just check` ALL GREEN.
- `just check` — exit 0, `=== just check: ALL GREEN ===` (fmt, clippy,
  test, build, orphan-exports 0 orphans, tool-coverage OK, doc-drift 0
  findings).

### Leftovers / next action

- Prerequisite engine/DOM/platform surfaces for the suite are listed
  per surface in `tests/speedometer/blockers.tsv`; every missing surface
  now names an owning `tasks/<id>` file:
  - `requestAnimationFrame`, `raf-callback`, `ResizeObserver` → M4-21;
    `performance`, `performance-mark-startTime` → M4-48.
  - `MessageChannel`, `message-channel-message` → M4-28.
  - `localStorage` cleared via merged M3-10 and is no longer a blocker.
  - `URL`, `URLSearchParams`, `Event`, `MouseEvent`, `KeyboardEvent`,
    `WheelEvent`, `document-createEvent` → M4-49.
  - `document-baseURI`, `document-elementFromPoint`,
    `dom-ownerDocument-defaultView`, `dom-getBoundingClientRect`,
    `dom-scrollIntoView`, `dom-scroll-properties`, `dom-focus`,
    `dom-click`, `dom-dispatchEvent`, `dom-firstChild`, `dom-style`,
    `window-innerWidth` → M4-50 (with M4-21 for dispatch).
  - `window-location`, `window-history` → M4-21; `window-postMessage`
    → M4-21/M4-17.
  - `dom-iframe`, `iframe-contentDocument`, `iframe-onload`,
    `iframe-contentWindow-body` → M4-17; `dom-shadowRoot` → M4-18.
  - `es-module-dynamic-import`, `es-module-top-level-await` → M3-75.
  - Element-target event dispatch background → M3-91 (with M4-21).
- `suite-entry` and the full completion run: once the blockers clear,
  M4-51 vendors the upstream workload payloads (~104 MiB under `suites/`),
  replaces the re-deferral path with a completion run, and publishes a
  Speedometer score with machine and method; the harness currently fails
  closed if the entry initialises.
