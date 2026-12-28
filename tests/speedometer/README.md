# speedometer — Vortex workload harness

Dev-only harness (task M3-46), run via its manifest path
like `test262-smoke`:

```
cargo run --release --manifest-path tests/speedometer/Cargo.toml
cargo run --release --manifest-path tests/speedometer/Cargo.toml -- --write-baseline  # only when recording a new measured baseline
cargo run --release --manifest-path tests/speedometer/Cargo.toml -- --verbose --reps 9
```

## What it measures — and what it does not

Each kernel in `workloads/` is authored pure JavaScript
in the shape of Speedometer's workloads (numeric loops,
string building, array operations, JSON round-trips, a
TodoMVC-style model, object-graph walks). The harness
executes each kernel repeatedly in one reused Vortex
runtime (one warmup, then timed repetitions) and reports
the median wall time per repetition. Every kernel folds
its result into one exact integer checksum, pinned in
`baseline.tsv`: the harness exits non-zero when a kernel
errors or its checksum drifts, so the gate proves the
engine computed the same work. The integer kernels are
exact on any machine; the `numbers` kernel also folds
`Math.sin`/`Math.cos`/`Math.sqrt` into its checksum, and
transcendental results can differ by an ulp between libm
implementations, so that one checksum is pinned to the
measured platform's libm behaviour rather than promised
bit-identical everywhere. Timings
are reported, never gated — wall-clock medians vary by
machine and load, so gating them would flake; the medians
measured for a named machine are recorded in
`docs/research/2026-12-measurement-depth-2.md`.

This is **not** upstream Speedometer 3.x, and no upstream
score is claimed from it. The upstream suite drives a
live DOM with `requestAnimationFrame`, timers, and
WebDriver-class automation; Spiral has the retained event
loop (M3-71) and a WebDriver BiDi subset (M3-05), but no
harness that runs the suite end to end. Building that
runner is ticketed separately (see the research doc's
leftover specs). What this harness closes is ADR 0011's
flat "Speedometer NOT MEASURED": Vortex throughput on
Speedometer-shaped work is now measured, reproducibly,
with the method above.

First measured run (2026-12-27, Apple M5 arm64, release,
medians of 5): arrays 217.0 ms, json 27.5 ms, numbers
31.4 ms, objects 30.3 ms, strings 242.5 ms, todo-model
784.4 ms; sum of medians 1333.0 ms. (An earlier sizing
with 5000-element arrays and 3000-part strings measured
8.4 s / 6.8 s per repetition; kernel sizes were reduced
to the values above so the gate stays fast. The checksum
baselines changed with the resizing and were regenerated
in the same change.)

## Reachability

This harness calls `spiral-vortex` directly (the
`Vortex::execute` surface the Test262 smoke harness also
uses); it does not drive the windowed binary path. The
measured feature (JS execution speed) lives in the
engine, exercised here without a DOM — page scripts run
through the same runtime in the renderer (M3-24/M3-45).

## Adding a kernel

Drop a `workloads/<name>.js` file whose final expression
is an IIFE returning one finite integer checksum, keep it
deterministic (seeded pseudo-randomness only), then run
with `--write-baseline` in the same change. Prefer
conservative language features (the kernels must run on
today's Vortex); a kernel that needs an unimplemented
feature fails closed and names the engine error.
