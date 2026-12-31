# speedometer — Vortex workload harness and upstream Speedometer attempt

Dev-only harness (tasks M3-46 and M3-101), run via its manifest
path like `test262-smoke`:

```
cargo run --release --manifest-path tests/speedometer/Cargo.toml
cargo run --release --manifest-path tests/speedometer/Cargo.toml -- --verbose --reps 9
cargo run --release --manifest-path tests/speedometer/Cargo.toml -- --write-baseline  # only when recording a new measured workload baseline
cargo run --release --manifest-path tests/speedometer/Cargo.toml -- --write-blockers  # only when recording a new measured upstream-surface baseline
```

The run has two separate parts. **The workload numbers are not a
Speedometer score** and are never presented as one.

## 1. Vortex workload baseline (M3-46)

Each kernel in `workloads/` is authored pure JavaScript in the shape of
Speedometer's workloads (numeric loops, string building, array
operations, JSON round-trips, a TodoMVC-style model, object-graph
walks). The harness executes each kernel repeatedly in one reused
Vortex runtime (one warmup, then timed repetitions) and reports the
median wall time per repetition. Every kernel folds its result into one
exact integer checksum, pinned in `baseline.tsv`: the harness exits
non-zero when a kernel errors or its checksum drifts, so the gate
proves the engine computed the same work. The integer kernels are exact
on any machine; the `numbers` kernel also folds
`Math.sin`/`Math.cos`/`Math.sqrt` into its checksum, and transcendental
results can differ by an ulp between libm implementations, so that one
checksum is pinned to the measured platform's libm behaviour rather
than promised bit-identical everywhere. Timings are reported, never
gated — wall-clock medians vary by machine and load, so gating them
would flake; the medians measured for a named machine are recorded in
`docs/research/2026-12-measurement-depth-2.md`.

First measured run (2026-12-27, Apple M5 arm64, release, medians of 5):
arrays 217.0 ms, json 27.5 ms, numbers 31.4 ms, objects 30.3 ms,
strings 242.5 ms, todo-model 784.4 ms; sum of medians 1333.0 ms. (An
earlier sizing with 5000-element arrays and 3000-part strings measured
8.4 s / 6.8 s per repetition; kernel sizes were reduced to the values
above so the gate stays fast. The checksum baselines changed with the
resizing and were regenerated in the same change.)

## 2. Upstream Speedometer 3.x attempt (M3-101)

`upstream/` holds the upstream Speedometer 3.x runner entry at the
commit pinned in `upstream/MANIFEST.txt` (`index.html`, `resources/`,
the suite list modules and the warmup page; the ~104 MiB workload
payloads are not vendored yet — see the manifest's subset rationale).
The harness serves the entry and its authored probe pages from a
loopback fixture server and drives them through the windowed shell path
(`ShellApp::navigate_to` -> per-site renderer -> broker -> frame, the
same path `tests/real-site-corpus` uses), pumping the retained event
loop after first paint.

The probe pages in `probes/` measure each surface the upstream runner
needs: `requestAnimationFrame` and a callback across frames,
`performance.now`/`mark`/`measure`, `MessageChannel`, `ResizeObserver`,
`localStorage`, `URL`/`URLSearchParams`, `Event`/`MouseEvent`/
`KeyboardEvent`/`WheelEvent`/`document.createEvent`, iframe
`contentDocument`/`contentWindow`/`onload`, shadow DOM, element
geometry (`getBoundingClientRect`, `elementFromPoint`, `scrollIntoView`,
scroll properties), `style`, `click`/`focus`/`dispatchEvent`,
`ownerDocument.defaultView`, `window.location`/`history`/`postMessage`,
dynamic `import()` and top-level `await`, alongside the surfaces already
present (DOM queries/selectors/innerHTML/mutation, timers across frames,
`fetch`, `structuredClone`, `navigator`, static ES modules). The suite
entry itself is attempted through the same path and checked for
initialisation (its title changes to `Speedometer 3` only once the
runner loads and runs).

`blockers.tsv` pins the measured status of every surface and the suite
entry. The harness **fails closed**: it prints the named blockers and
exits successfully only while the measured set matches the pinned
deferral; any surface appearing, disappearing or changing status, or
the suite entry initialising, exits non-zero naming the drift (and the
entry initialising always asks for the full suite run to be wired
rather than a new deferral). No upstream score is claimed while
`blockers.tsv` has blockers.

Measured 2026-12-31 (Apple M5 arm64, macOS 27.0 / Darwin 27.0.0,
release profile): 25 surfaces ok, 36 surfaces missing and the suite
entry blocked, and the vendored entry does not initialise (title stays
`Speedometer Next`; the renderer also reports `resources/main.mjs`
failing to parse its dynamic `import`). `localStorage` cleared after
merged M3-10; the baseline was re-measured on that merged head.
The re-deferral blockers per missing surface are in `blockers.tsv`.
Full vendoring of the workload payloads and the end-to-end run are the
follow-up once those prerequisite surfaces land; the prerequisite work
lives outside this crate (engine/DOM/platform surfaces).

## Reachability

The workload half calls `spiral-vortex` directly (`Vortex::execute`,
the surface the Test262 smoke harness also uses); it measures JS
execution speed without a DOM, and page scripts run through the same
runtime in the renderer (M3-24/M3-45).

The upstream-attempt half calls `spiral-browser`'s `ShellApp`
(`navigate_to` -> per-site `spiral-renderer` process -> broker ->
frame, then `pump_retained_loop` and IPC `find_text` for probe markers),
so every measured surface and the suite-entry attempt cross the real
windowed binary path. Its output is the named blocker list checked
against `blockers.tsv`; no score is emitted.

## Adding a kernel

Drop a `workloads/<name>.js` file whose final expression is an IIFE
returning one finite integer checksum, keep it deterministic (seeded
pseudo-randomness only), then run with `--write-baseline` in the same
change. Prefer conservative language features (the kernels must run on
today's Vortex); a kernel that needs an unimplemented feature fails
closed and names the engine error.
