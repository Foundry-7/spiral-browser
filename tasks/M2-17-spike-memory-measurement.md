---
id: M2-17
title: "SPIKE: Bet-1/Bet-4 measurement programme — slope, accounting, checkpoint"
status: done
branch: task/M2-17
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on:
  - M1-03
owns:
  - docs/decisions/
  - benches/
  - tests/
  - crates/spiral-vortex/src/gc/
  - docs/research/
accept:
  - "cargo test --workspace"
  - "just check"
---

# M2-17 — SPIKE: Bet-1/Bet-4 measurement programme — slope, accounting, checkpoint

Pre-registered measurement programme (audit sections 4 and 8), not a feature: 30-tab mixed corpus shared-vs-isolated footprint slope (kill at <1.5x), per-origin accounting error vs isolated ground truth (kill hard budgets at >20% residual), GC pause attribution via foreground rAF-gap histograms under background-origin allocation bursts, and a Bet-4 checkpoint/restore benchmark (kill at p50 restore >500ms or write >2x heap). Results recorded as an ADR amendment with go/no-go per gate; benches/ stops being a .gitkeep.

## Result

Implemented the measurement programme against the GC prototype that exists today, and recorded go/no-go per pre-registered gate in ADR 0011 (amending ADR 0008) with full method and raw tables in `docs/research/2026-12-memory-measurement-programme.md`.

What changed (all inside `owns:`):

- `crates/spiral-vortex/src/gc/measurement.rs` (new): deterministic 30-tab mixed corpus (5 archetypes, seed 42), shared-vs-isolated footprint rows and least-squares slope, per-origin accounting vs isolated ground truth, synthetic-frame pause attribution with no-burst control, checkpoint timing, gate verdict functions, and the shared-infrastructure sensitivity solver. Colocated tests for every public function.
- `crates/spiral-vortex/src/gc/checkpoint.rs` (new): Bet-4 spike serialiser/restore for string and shape cells (slot versions, roots, accounted bytes preserved and verified; object cells rejected by typed error, trailing/truncated/corrupt input rejected). Colocated tests.
- `gc/arena.rs` / `gc/heap.rs`: traced-payload and modelled-footprint accessors (the documented capacity-based model the gates calibrate against), checkpoint accessors and restore constructors, with colocated tests.
- `tests/memory-spike/` (new standalone harness crate, parser-wpt precedent): programme binary, `baseline.tsv` regression gate (byte metrics; timing excluded), gate tests. `benches/memory-bench/` (new standalone crate; `benches/.gitkeep` removed): release timing bench for checkpoint and pause metrics.
- `docs/decisions/0011-bet1-bet4-measurement-programme.md` (new ADR) + `docs/decisions/README.md` index update.

Gate outcomes measured 2026-12-18 (Apple M5, release; byte metrics deterministic):

- Slope: shared 1,373,227.9 B/tab vs isolated 1,373,571.9 B/tab, ratio 1.0003; at 30 tabs 41,555,998 B vs 41,565,974 B modelled, ratio 1.0002. **FAIL** (<1.5× kill). Sensitivity: ≈722,408 B/tab duplicated shared runtime per isolated heap would be needed inside traced bytes for 1.5×.
- Accounting: accounted 29,577,690 B vs modelled 41,555,998 B, residual 11,978,308 B = 28.82%. **FAIL** (>20% kills hard budgets; soft budgets only).
- Pause: no rAF or wired event loop exists, so the specified rAF-gap gate is **NOT MEASURABLE**; proxy (3,000 synthetic frames, 50 bursts): collect-frame p95 30 µs, max gap 36 µs, ≈7 µs per background collect on the mutator thread. No pause-isolation claim.
- Checkpoint (string/shape tier): snapshot 30,845,104 B (×0.742 modelled, ×1.043 traced), write p50 3,290 µs, restore p50 4,619 µs over 25 repeats. Gates pass on the measured tier; full-renderer checkpoint **not measured** (object cells rejected; no DOM/layout state). Decision: Bet-4 product commitment NO-GO, spike artefact retained.
- Speed gate (Speedometer regression): **NOT MEASURED** (no harness, no windowed browser).

Commands run and outcomes:

- `bash scripts/doctor.sh` — healthy.
- `cargo test -p spiral-vortex gc::` — 41 passed, 0 failed.
- `cargo test --workspace` — 590 passed, 0 failed.
- `just check` — ALL GREEN (fmt, clippy `-D warnings`, tests, build, orphan-exports audit, tool-coverage, doc-drift).
- `cargo test --manifest-path tests/memory-spike/Cargo.toml` — 2 passed (baseline gate + malformed-baseline rejection).
- `cargo clippy --manifest-path tests/memory-spike/Cargo.toml --all-targets -- -D warnings` and the same for `benches/memory-bench/` — clean (standalone crates are outside `just check`, per the parser-wpt precedent).
- `cargo run --release --manifest-path tests/memory-spike/Cargo.toml` and `cargo run --release --manifest-path benches/memory-bench/Cargo.toml` — produced the ADR tables above (two bench runs agreed within ~10% on checkpoint timings).

Left open (recorded in ADR 0011, not silently dropped): process-level `phys_footprint` slope re-measurement once a windowed shell spawns real subprocesses (M2-13/M3); rAF pause attribution once the event loop exists, requiring off-mutator collection design; object-cell and document checkpoint once values are heap-resident (M2-06); Speedometer gate once a harness exists. Per-site process isolation remains the architecture default; hard per-origin budgets are killed.
