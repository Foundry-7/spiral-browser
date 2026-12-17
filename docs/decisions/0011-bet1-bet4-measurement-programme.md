# ADR 0011 — Bet-1/Bet-4 measurement programme results: slope and accounting fail, checkpoint spike scoped pass

- **Date:** 2026-12-18
- **Status:** Accepted (amends ADR 0008’s Bet-1/Bet-4 dispositions with measured gate outcomes)
- **Task:** M2-17 (this PR implements it)
- **Evidence:** [memory measurement programme research record](../research/2026-12-memory-measurement-programme.md)
  (method, corpus, raw tables, reproduction commands)

## Context

ADR 0008 kept Bet 1 (shared-everything) in hybridised form and
Bet 4 (persistent renderer) as a spike, both behind
pre-registered kill gates from the December 2026 audit
(sections 4 and 8): shared-vs-isolated footprint slope at 30
mixed tabs (kill below 1.5×), per-origin accounting residual
(kill hard budgets above 20%), pause attribution, and the
checkpoint gates (restore p50 ≤500 ms, write ≤2× heap). M2-17
builds the measurement programme those gates require and
records go/no-go per gate. Thresholds were not adjusted after
seeing numbers.

What the measurements could reach is bounded by what exists:
the per-origin GC arenas are real but the interpreter
allocates nothing into them today; there is no rAF, no
window, no tabs, and no processes. The full method, corpus,
and limitations are in the research record; the headline
results (30-tab mixed corpus, modelled traced bytes, release
timing on Apple M5, 2026-12-18):

| Gate | Metric | Threshold | Measured | Verdict |
|---|---|---|---|---|
| Bet-1 slope | Isolated/shared marginal slope and 30-tab ratio | ≥1.5× | Slope ratio 1.0003; at-30 ratio 1.0002 | **FAIL** |
| Bet-1 accounting | Unattributed residual vs modelled footprint | ≤10% target; >20% kills hard budgets | 28.82% | **FAIL** |
| Bet-1 pause | Foreground rAF-gap attribution under background bursts | Excess p95 ≤1 frame | No rAF exists; proxy collect-frame p95 30 µs | **NOT MEASURABLE** as specified |
| Bet-1 speed | Speedometer regression from tagging | Kill >5% | No harness, no windowed browser | **NOT MEASURED** |
| Bet-4 checkpoint | Restore p50; snapshot write vs heap | ≤500 ms; ≤2× | 4.6 ms; ×0.742 modelled (×1.043 traced), string/shape tier only | **PASS (scoped)** |

## Decision

1. **Bet-1 slope gate FAILS; per-site process isolation
   remains the architecture.** On the only footprint model
   that exists, shared and isolated traced contents are ~1.0×
   apart at every tab count (41,555,998 B vs 41,565,974 B
   modelled at 30 tabs). Per the pre-registered consequence,
   shared-everything is not committed as the product
   architecture; the Ladybird-style per-site fallback (M2-13)
   is the path. Sensitivity: isolated heaps would each need
   ≈0.69 MiB of duplicated shared runtime counted *inside*
   traced bytes for 1.5× — real process fixed costs sit
   outside the traced model and outside any harness Spiral
   has, so the gate can only be re-run against process-level
   `phys_footprint` once a windowed shell spawns real
   subprocesses. No shared-slope claim may be made until then.
2. **Accounting gate FAILS; hard per-origin budgets are
   killed.** The enforceable figure (`live_bytes`, 29,577,690
   B) understates modelled traced footprint (41,555,998 B) by
   28.82%, above the 20% kill line. Per-origin budgets may
   exist only as soft degradation signals. Any future hard
   claim must first charge slot/capacity overhead per origin
   in the enforceable figure and re-measure under 20%
   (target 10%).
3. **Pause attribution is NOT MEASURABLE as specified, and no
   pause-isolation claim survives.** The proxy (synthetic
   frames, background bursts collected on the mutator thread)
   measures collection cost itself (~7 µs per ~1k-cell collect)
   because foreground and background share one thread and one
   `&mut VortexHeap` by construction. Per-origin arenas do
   not imply per-origin pauses in this design. Re-measurement
   requires the event loop/rAF the engine does not yet have,
   and a design that collects off the mutator thread (audit
   section 3’s concurrent-marking bar).
4. **Bet-4 checkpoint gates PASS on the spike tier; Bet-4 as a
   product bet is NO-GO.** The M2-17 serialiser restores the
   30-tab string/shape heap at p50 4.6 ms with a ×0.742
   modelled write ratio — comfortably inside both gates. But
   object cells are rejected, and there is no DOM, layout, or
   document state to checkpoint: the full persistent-renderer
   measurement does not exist. Per ADR 0008’s binary
   disposition (ship or abandon; no product commitment before
   measurement), the product commitment is abandoned for now:
   freeze/discard/bfcache-style retention remains the
   lifecycle baseline. The checkpoint artefact
   (`gc/checkpoint.rs`) is retained as the spike seed; its
   gates re-run when heap-resident values and a document
   checkpoint exist (bytecode VM heap residency, M2-06, is the
   prerequisite).
5. **The programme is codified, thresholds frozen.** Corpus,
   modelled-footprint definition, gate functions, the gated
   `baseline.tsv`, and the release bench are the permanent
   harness (`gc/measurement.rs`, `tests/memory-spike/`,
   `benches/memory-bench/`). Byte-metric drift fails
   `tests/memory-spike` until the ADR is amended with new
   numbers. That harness is a standalone manifest-path crate
   (the parser-wpt precedent): its gate runs via
   `cargo test --manifest-path tests/memory-spike/Cargo.toml`
   and sits outside `just check`/CI, so drift surfaces when the
   harness command is run, not on every workspace check. Gate
   thresholds (1.5×, 10%/20%, 500 ms, 2×, one
   frame) carry forward unchanged to any re-measurement.

## Consequences

- M2-13 (hybrid sandbox/process isolation) proceeds with
  per-site processes as the default for untrusted content;
  shared contexts, if revisited, need a process-level slope
  measurement first. Capability types remain internal
  discipline (ADR 0008), now also without a memory-slope
  justification to lean on.
- No hard per-origin memory budgets anywhere until accounting
  re-measures under threshold. Soft budgets and degradation
  remain available.
- Bet-4 work stops at the spike artefact. Restarting it
  requires heap-resident objects (M2-06) and is a new gate
  run, not a continuation by inertia.
- `STATE.md`/`PLAN.md` gate-status updates are the
  orchestrator’s wave edit, per task-loop rules; this ADR is
  the record they summarise.

## Wiring

Implemented by task M2-17 in this PR: `gc/measurement.rs` and
`gc/checkpoint.rs` (with colocated tests), modelled-footprint
accessors on `OriginArena`/`VortexHeap`, the standalone
programme harness and gated baseline under `tests/memory-spike/`,
and the timing bench under `benches/memory-bench/`.
Verification: `cargo test --workspace`, the harness gate test
(`cargo test --manifest-path tests/memory-spike/Cargo.toml`),
and `just check`.
