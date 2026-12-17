# Memory measurement programme — Bet-1 slope/accounting, Bet-4 checkpoint (M2-17)

_Method and raw results for the pre-registered spike gates in
[ADR 0011](../decisions/0011-bet1-bet4-measurement-programme.md)
(audit sections 4 and 8). This document is the evidence record;
the ADR is the decision. Numbers below were produced by the
harnesses named here, on 2026-12-18, Apple M5 (macOS 27,
arm64), cargo 1.100.1, release builds for every timing figure.
Byte metrics are build-mode independent and regression-gated by
`tests/memory-spike/baseline.tsv`._

## What exists to measure today (the honest starting point)

The programme measures the GC prototype that exists, not the
design the audit hopes for:

- `VortexHeap`/`OriginArena` (per-origin arenas in one heap)
  exist in `crates/spiral-vortex/src/gc/`, but the interpreter
  allocates **nothing** into the heap: every production
  allocation into it is from tests. Runtime values are cloned
  `JsValue`s. There is no origin-tagged runtime heap yet.
- There is no `requestAnimationFrame`, no event-loop tick wired
  to the interpreter, no window, and no tabs. Vortex is not
  invoked by the binary.
- There was no checkpoint serialisation at all. M2-17 adds a
  spike serialiser (`gc/checkpoint.rs`) covering string and
  shape cells — the payloads heap allocations use today — and
  rejecting object cells by typed error.
- There are no processes to weigh. “Isolated” below means one
  `VortexHeap` per tab in-process: a stand-in for the traced
  contents of an isolated tab, explicitly **not** a process
  footprint. RSS/phys_footprint measurement requires the
  windowed shell and real subprocesses (M2-13/M3).

Every verdict in ADR 0011 is scoped by these facts. Where the
specified metric cannot be measured, the gate is recorded as
not measurable rather than estimated.

## Corpus

Deterministic (xorshift64*, seed 42 for the programme; no
randomness source, no dependency). Five archetypes rotate
across 30 tabs, counts jittered ±10% per tab:

| Archetype | Live strings/tab | Garbage strings/tab | Shapes/tab | Shape props |
|---|---|---|---|---|
| Document | 2400 | 600 | 40 | 2–9 |
| App shell | 1600 | 400 | 120 | 2–17 |
| Media page | 900 | 300 | 20 | 2–7 |
| Forum thread | 3200 | 800 | 60 | 2–13 |
| Shop | 2000 | 500 | 90 | 2–15 |

String payload lengths: 70% in 16–255 B, 25% in 256–1023 B,
5% in 1024–8191 B (mean traced payload at 30 tabs: 476.7 B
over 62,051 live cells). Protocol per tab: allocate live
(rooted) and garbage (unrooted) cells, then collect the origin
once; footprints are the idle post-collection heap. Corpus
code: `mixed_corpus` in `crates/spiral-vortex/src/gc/measurement.rs`.

## Footprint model

Modelled bytes (`OriginArena::modelled_bytes`) count slot and
version array capacities, free-list and root-array capacities,
and per-cell payload heap bytes by payload kind. Heap modelled
bytes add one `OriginArena` struct and map entry per origin
plus the `VortexHeap` struct. The model excludes allocator
rounding, fragmentation, binary/code, and RSS. It is the
audit’s “live traced bytes” metric with capacities charged —
the figure a budget enforcer could in principle charge per
origin — not committed pages and not `phys_footprint`.

## Results

### Footprint rows (bytes, deterministic)

From `cargo run --release --manifest-path tests/memory-spike/Cargo.toml`
(identical in debug; gated in `baseline.tsv`):

| Tabs | Shared modelled | Isolated modelled | Shared traced | Isolated traced |
|---|---|---|---|---|
| 1 | 1,609,933 | 1,609,933 | 1,172,975 | 1,172,975 |
| 5 | 7,237,914 | 7,239,290 | 4,904,584 | 4,904,584 |
| 10 | 14,355,313 | 14,358,409 | 10,038,725 | 10,038,725 |
| 15 | 21,230,554 | 21,235,370 | 14,941,126 | 14,941,126 |
| 20 | 27,810,039 | 27,816,575 | 19,752,595 | 19,752,595 |
| 25 | 34,675,510 | 34,683,766 | 24,668,992 | 24,668,992 |
| 30 | 41,555,998 | 41,565,974 | 29,577,690 | 29,577,690 |

Slope (least squares over the rows): shared 1,373,227.9 B/tab,
isolated 1,373,571.9 B/tab, ratio **1.0003**; ratio at 30 tabs
**1.0002**. Kill threshold 1.5×. **FAIL.**

Why the ratio is 1.0003, mechanically: both modes hold the
same cells; the only modelled difference is per-heap structure
(measured empty-heap modelled size: 344 B). The traced
contents are identical by construction, so a traced-bytes
slope test can only pass if isolated heaps duplicate shared
infrastructure *inside the traced heap*. Sensitivity
(`shared_infra_bytes_for_ratio`, fixed terms at the measured
empty-heap size): isolated heaps would each need to duplicate
≈722,408 B (≈0.69 MiB) of shared runtime for the 30-tab ratio
to reach 1.5×. Real process fixed costs (binary, code caches,
fonts, GPU/compositor state) live outside this model and
outside this harness. The audit’s own bound applies: site
isolation’s measured field cost was +9–13% of total browser
memory (audit section 4), so a 1.5× *total-footprint* win was
always going to have to come from the marginal slope — and on
traced bytes the slope here is flat.

### Accounting residual (deterministic)

At 30 tabs, shared mode: accounted (`live_bytes`) 29,577,690 B
(= traced payload), modelled 41,555,998 B, residual
11,978,308 B = **28.82%** unattributed. Kill threshold >20%
(hard budgets dropped); target ≤10%. **FAIL.** Modelled
overhead averages 193.0 B per live cell (slot/version
capacities including post-collection slack, shape entry
overhead). The enforceable figure today therefore understates
traced footprint by more than a quarter: hard per-origin caps
charged against `live_bytes` would be caps in name only.

### GC pause attribution (release timing, proxy)

`benches/memory-bench` (3,000 synthetic foreground frames,
50 background bursts of 1,024 garbage cells, collect every
60 frames): frame gap p50 0 µs, p95 0 µs, collect-frame p95
30 µs, max 36 µs; control p95 0 µs; summed background collect
time 353 µs (≈7 µs per collect at this arena scale). The
synthetic foreground tick touches one rooted cell and does no
JS or rendering work, and collection runs on the mutator
thread through the same `&mut VortexHeap` — so the
collect-frame gap *is* the collection cost, measured. There
is no rAF to histogram. As specified (foreground rAF gaps),
the gate is **not measurable**; as a proxy it shows only that
collecting a ~1k-cell background arena costs microseconds,
which was never the risk. The design question the audit poses
— background collection must not stall the foreground
(audit section 3: beat concurrent marking, not a strawman) —
is unanswered by this prototype because foreground and
background share one thread and one heap lock by construction.

### Bet-4 checkpoint (release timing, string/shape tier)

Snapshot of the 30-tab shared heap: 30,845,104 B =
×0.742 of modelled heap (41,555,998 B), ×1.043 of traced
payload (29,577,690 B). Write p50 3,290 µs, restore p50
4,619 µs over 25 round-trips (a second release run measured
write 3.18–3.63 ms, restore 4.21–5.03 ms). Gates: restore p50
≤500 ms and write ≤2× heap. **PASS on the measured tier** —
with the scope stated in ADR 0011: string/shape cells only,
in-memory `Vec<u8>` round-trip (no disk writeback, demand
paging, integrity, or versioning), no DOM/layout state, and
object cells rejected rather than checkpointed. Restore
preserves slot indices, versions, roots, and accounted bytes
(verified per round-trip in `measure_checkpoint`); the free
list is rebuilt in ascending slot order.

### Speed gate (not measured)

Audit section 8 also pre-registers a Speedometer regression
kill (>5%) for tagging/barrier overhead. There is no
Speedometer harness, no windowed browser, and the binary does
not invoke Vortex today. **NOT MEASURED** — recorded so the
absence is explicit, not silently dropped.

## Reproduction

```sh
cargo run --release --manifest-path tests/memory-spike/Cargo.toml
cargo run --release --manifest-path benches/memory-bench/Cargo.toml
cargo test --manifest-path tests/memory-spike/Cargo.toml   # baseline gate
cargo test -p spiral-vortex gc::                          # colocated tests
```

`--baseline <path>` on the programme binary rewrites
`baseline.tsv`; changing that file requires the new numbers in
ADR 0011, per the gate test’s contract.
