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

### Fix round 1 (PR #33 cross-vendor review, REQUEST CHANGES)

Fixed the two blocking checkpoint-deserialiser defects and the review's cheap hardening suggestions; gate outcomes and deterministic byte metrics above are unchanged.

- `crates/spiral-vortex/src/gc/checkpoint.rs`: every count read from the input is now validated against the remaining byte length before it sizes an allocation — shape `prop_count` (minimum 6 bytes per property), root and stack-root counts (8 bytes each), arena count (18 bytes per arena record), and slot count (5 bytes each, guard tightened from `remaining / 5 + 1`) — returning `CheckpointError::Corrupt`, never an allocation attempt. String payload lengths above the `u16` cell size are also rejected before reading. The stored `next_origin` is converted with `u16::try_from` and values above `u16::MAX` are rejected (zero check kept), replacing the truncating `as u16` cast. Write-side hardening: serialised lengths/counts go through a checked `u32` conversion (no truncation at 4 GiB), and `serialise_heap` rejects a map arena at origin 0 colliding with the interned arena. Root/stack-root error messages now name the list kind.
- `crates/spiral-vortex/src/gc/measurement.rs`: `pause_gate` returns `NotMeasurable` when no background collection was measured; `slope_report` takes at-maximum figures from the largest tab count rather than the last row; `footprint_rows` reports the clamped count actually measured when a request exceeds the corpus.
- `docs/decisions/0011-bet1-bet4-measurement-programme.md`: decision 5 now states explicitly that the `tests/memory-spike` gate is a standalone manifest-path command outside `just check`/CI (parser-wpt precedent).
- Tests (colocated, checkpoint corrupt-input coverage that previously had none): huge `prop_count`, huge root/stack-root counts, huge arena/slot counts, `next_origin` above `u16::MAX` (with the `u16::MAX` boundary still restoring), oversized string length, unknown cell type tag, invalid present flag, duplicate shape property, stored/recomputed live-byte mismatch, unresolvable root and stack-root keys, free payload in an occupied slot, and a map arena at origin 0 on write; plus one measurement test for clamped footprint rows/max-row slope and a no-collect case in the existing gate test. By construction the huge-count tests could not pass on the pre-fix code: they fed `u32::MAX` straight to `HashMap::with_capacity`/`Vec::with_capacity`, which aborts on allocation failure (not executed against the pre-fix code for that reason); the `next_origin` test restored a corrupt heap with id 0 on the pre-fix cast.

Commands run and outcomes (fix round):

- `bash scripts/doctor.sh` — healthy.
- `cargo test -p spiral-vortex gc::` — first run 53 passed, 1 failed (the new slot-count fixture tripped the earlier arena-count guard as designed; fixture padded so the slot guard fires), then 54 passed, 0 failed.
- `cargo test --manifest-path tests/memory-spike/Cargo.toml` — 2 passed (`baseline_matches_programme`, `malformed_baseline_is_rejected`); deterministic byte metrics unchanged, so every ADR 0011 number above stands.
- `cargo fmt --check` — two formatting diffs, both in `checkpoint.rs`; `cargo fmt` applied them.
- `cargo test --workspace` — passed, 603 passed including 1 doctest, 0 failed.
- `just check` — ALL GREEN (fmt, clippy `-D warnings`, tests, build, orphan-exports audit, tool-coverage, doc-drift).
