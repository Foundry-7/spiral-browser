//! Bet-1/Bet-4 measurement programme (M2-17, audit sections 4
//! and 8): the harness that turns the pre-registered kill gates
//! into numbers against the GC heap Spiral actually has today.
//!
//! The programme measures four gates, each with its threshold
//! pre-registered in the audit before any number was taken:
//!
//! - **Slope.** Shared-vs-isolated modelled footprint across a
//!   30-tab mixed corpus (see `mixed_corpus`). Kill below 1.5x:
//!   `SLOPE_KILL_RATIO`.
//! - **Accounting.** Residual between per-origin accounted bytes
//!   (`live_bytes`, the only figure a budget enforcer can see)
//!   and modelled traced footprint. Target at most 10%
//!   unattributed; kill hard budgets above 20%:
//!   `ACCOUNTING_TARGET_RESIDUAL`, `ACCOUNTING_KILL_RESIDUAL`.
//! - **Pause attribution.** Foreground frame-gap histogram under
//!   background-origin allocation bursts, with a no-burst control
//!   run. There is no `requestAnimationFrame` and no foreground
//!   loop in the engine today, so this is a proxy measured on
//!   synthetic frame ticks, and the ADR records it as such.
//! - **Checkpoint.** Snapshot write size and restore p50 via
//!   `super::checkpoint`, against restore p50 at most 500 ms and
//!   write at most twice the heap: `CHECKPOINT_RESTORE_P50_LIMIT_US`,
//!   `CHECKPOINT_WRITE_LIMIT_RATIO`.
//!
//! Footprints are modelled traced bytes
//! (`OriginArena::modelled_bytes`), a documented capacity-based
//! model —
//! never RSS. The audit is explicit that macOS ground truth is
//! `phys_footprint` and that committed pages are the wrong
//! metric; this harness has no windowed process to weigh, so it
//! reports the traced model and labels it. Timing percentiles
//! come from this module's runs and are recorded with their
//! machine in the ADR; byte metrics are deterministic and are
//! regression-gated by `tests/memory-spike/baseline.tsv`.

use std::time::Instant;

use super::arena::OriginArena;
use super::checkpoint::{restore_heap, serialise_heap, CheckpointError};
use super::header::{CellHeader, CellType};
use super::heap::VortexHeap;
use super::key::{CellPayload, Shape, TaggedCell};

/// Slope kill ratio: below this shared-vs-isolated win at 30 tabs,
/// the audit falls back to per-site processes (audit section 8).
pub const SLOPE_KILL_RATIO: f64 = 1.5;
/// Accounting target: unattributed residual fraction at or below
/// this keeps page-exact accounting claims credible.
pub const ACCOUNTING_TARGET_RESIDUAL: f64 = 0.10;
/// Accounting kill threshold: above this residual, hard per-origin
/// budgets are dropped permanently (soft degradation only).
pub const ACCOUNTING_KILL_RESIDUAL: f64 = 0.20;
/// Checkpoint gate: restore p50 must not exceed this duration.
pub const CHECKPOINT_RESTORE_P50_LIMIT_US: u64 = 500_000;
/// Checkpoint gate: snapshot bytes must not exceed this multiple
/// of the modelled live heap.
pub const CHECKPOINT_WRITE_LIMIT_RATIO: f64 = 2.0;
/// One 60 Hz frame budget in microseconds; the pause gate allows
/// a background collection at most this much excess p95 gap.
pub const FRAME_BUDGET_US: u64 = 16_700;

/// One tab of the mixed corpus: rooted live string payload
/// lengths (bytes), unrooted garbage string lengths, and shape
/// property counts. Payloads are lengths, not contents, so a
/// corpus is cheap to describe and identical across runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CorpusTab {
    /// Rooted live string payload lengths in bytes.
    pub live_strings: Vec<usize>,
    /// Unrooted garbage string payload lengths in bytes; built
    /// then swept by a per-origin collection before measuring.
    pub garbage_strings: Vec<usize>,
    /// Rooted shape cells by property count.
    pub shape_props: Vec<usize>,
}

/// Small deterministic PRNG (xorshift64*) so corpus generation
/// needs no dependency and is reproducible bit-for-bit.
struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, bound: u64) -> usize {
        (self.next() % bound) as usize
    }
}

fn payload_len(rng: &mut Lcg) -> usize {
    // Mostly small strings with a long tail: 70% under 256 bytes,
    // 25% to 1 KiB, 5% to 8 KiB. Every length fits the u16 cell
    // size field with room to spare.
    match rng.below(100) {
        0..=69 => 16 + rng.below(240),
        70..=94 => 256 + rng.below(768),
        _ => 1024 + rng.below(7168),
    }
}

fn jittered_count(rng: &mut Lcg, base: usize) -> usize {
    // Deterministic +/-10% variation around the archetype base.
    base * (90 + rng.below(21)) / 100
}

/// Build the mixed-tab corpus: five archetypes (document, app
/// shell, media page, forum thread, shop) rotating across tabs,
/// each with a deterministic seeded profile. The same seed and
/// tab count always produce the same corpus, in any build mode.
pub fn mixed_corpus(tab_count: usize, seed: u64) -> Vec<CorpusTab> {
    // (live strings, garbage strings, shapes, shape prop range)
    const ARCHETYPES: [(usize, usize, usize, usize); 5] = [
        (2400, 600, 40, 8),   // document
        (1600, 400, 120, 16), // app shell
        (900, 300, 20, 6),    // media page
        (3200, 800, 60, 12),  // forum thread
        (2000, 500, 90, 14),  // shop
    ];
    let mut rng = Lcg(seed.max(1));
    (0..tab_count)
        .map(|index| {
            let (live, garbage, shapes, prop_span) = ARCHETYPES[index % ARCHETYPES.len()];
            CorpusTab {
                live_strings: (0..jittered_count(&mut rng, live))
                    .map(|_| payload_len(&mut rng))
                    .collect(),
                garbage_strings: (0..jittered_count(&mut rng, garbage))
                    .map(|_| payload_len(&mut rng))
                    .collect(),
                shape_props: (0..jittered_count(&mut rng, shapes))
                    .map(|_| 2 + rng.below(prop_span.max(1) as u64))
                    .collect(),
            }
        })
        .collect()
}

fn shape_cell(origin_id: u16, prop_count: usize) -> TaggedCell {
    let mut properties = std::collections::HashMap::with_capacity(prop_count);
    for index in 0..prop_count {
        properties.insert(format!("p{index}"), index as u16);
    }
    let size: usize = properties.keys().map(|key| key.len() + 2).sum();
    TaggedCell {
        header: CellHeader::new(CellType::Shape, origin_id),
        size: size as u16,
        payload: CellPayload::Shape(Shape {
            properties,
            next_slot: prop_count as u16,
        }),
    }
}

fn fill_tab(heap: &mut VortexHeap, origin_id: u16, tab: &CorpusTab) {
    for &len in &tab.live_strings {
        let key = heap.alloc_in(origin_id, TaggedCell::string("x".repeat(len), origin_id));
        heap.arena(origin_id).add_root(key);
    }
    for &len in &tab.garbage_strings {
        let _ = heap.alloc_in(origin_id, TaggedCell::string("y".repeat(len), origin_id));
    }
    for &props in &tab.shape_props {
        let key = heap.alloc_in(origin_id, shape_cell(origin_id, props));
        heap.arena(origin_id).add_root(key);
    }
    // One collection per tab before measuring: the footprint that
    // matters is the idle live heap, not the transient garbage.
    let _ = heap.collect_origin(origin_id);
}

/// Build the shared-mode heap: one `VortexHeap`, one origin arena
/// per corpus tab, garbage collected per origin.
pub fn build_shared_heap(corpus: &[CorpusTab]) -> VortexHeap {
    let mut heap = VortexHeap::new();
    for tab in corpus {
        let origin_id = heap.new_origin();
        fill_tab(&mut heap, origin_id, tab);
    }
    heap
}

/// Build the isolated-mode ground truth: one `VortexHeap` per
/// corpus tab (the in-process stand-in for one process per tab —
/// the harness has no real processes to weigh; see module docs),
/// each garbage collected.
pub fn build_isolated_heaps(corpus: &[CorpusTab]) -> Vec<VortexHeap> {
    corpus
        .iter()
        .map(|tab| {
            let mut heap = VortexHeap::new();
            let origin_id = heap.new_origin();
            fill_tab(&mut heap, origin_id, tab);
            heap
        })
        .collect()
}

/// Modelled and traced footprint at one tab count, both modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FootprintRow {
    /// Tab count this row was measured at.
    pub tabs: usize,
    /// Shared-mode modelled footprint bytes.
    pub shared_modelled_bytes: usize,
    /// Isolated-mode modelled footprint bytes (summed heaps).
    pub isolated_modelled_bytes: usize,
    /// Shared-mode traced payload bytes.
    pub shared_traced_bytes: usize,
    /// Isolated-mode traced payload bytes (summed heaps).
    pub isolated_traced_bytes: usize,
}

/// Measure footprint rows at each requested tab count. A count
/// above the corpus length is clamped to the corpus, and the row
/// reports the clamped count actually measured; each row builds
/// fresh heaps from the corpus prefix, so rows are independent.
pub fn footprint_rows(corpus: &[CorpusTab], tab_counts: &[usize]) -> Vec<FootprintRow> {
    tab_counts
        .iter()
        .map(|&count| {
            let prefix = &corpus[..count.min(corpus.len())];
            let shared = build_shared_heap(prefix);
            let isolated = build_isolated_heaps(prefix);
            FootprintRow {
                tabs: prefix.len(),
                shared_modelled_bytes: shared.modelled_bytes(),
                isolated_modelled_bytes: isolated.iter().map(VortexHeap::modelled_bytes).sum(),
                shared_traced_bytes: shared.traced_payload_bytes(),
                isolated_traced_bytes: isolated.iter().map(VortexHeap::traced_payload_bytes).sum(),
            }
        })
        .collect()
}

/// Least-squares slope of `y` over `x` points, as
/// `(intercept, slope)`. Fewer than two distinct points slope 0.
fn least_squares(points: &[(f64, f64)]) -> (f64, f64) {
    if points.len() < 2 {
        return (points.first().map_or(0.0, |p| p.1), 0.0);
    }
    let n = points.len() as f64;
    let mean_x = points.iter().map(|p| p.0).sum::<f64>() / n;
    let mean_y = points.iter().map(|p| p.1).sum::<f64>() / n;
    let mut numerator = 0.0;
    let mut denominator = 0.0;
    for &(x, y) in points {
        numerator += (x - mean_x) * (y - mean_y);
        denominator += (x - mean_x) * (x - mean_x);
    }
    if denominator == 0.0 {
        return (mean_y, 0.0);
    }
    let slope = numerator / denominator;
    (mean_y - slope * mean_x, slope)
}

/// Slope and at-maximum ratios derived from footprint rows.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SlopeReport {
    /// Shared-mode marginal bytes per added tab (regression).
    pub shared_slope_bytes_per_tab: f64,
    /// Isolated-mode marginal bytes per added tab (regression).
    pub isolated_slope_bytes_per_tab: f64,
    /// Isolated slope divided by shared slope; the gate metric.
    pub slope_ratio: f64,
    /// Shared modelled bytes at the largest measured tab count.
    pub shared_at_max_bytes: usize,
    /// Isolated modelled bytes at the largest measured tab count.
    pub isolated_at_max_bytes: usize,
    /// Isolated/shared modelled bytes at that tab count.
    pub ratio_at_max: f64,
    /// Largest measured tab count (0 when no rows were measured).
    pub tabs_at_max: usize,
}

/// Reduce footprint rows to the slope gate's numbers.
pub fn slope_report(rows: &[FootprintRow]) -> SlopeReport {
    let shared_points: Vec<(f64, f64)> = rows
        .iter()
        .map(|r| (r.tabs as f64, r.shared_modelled_bytes as f64))
        .collect();
    let isolated_points: Vec<(f64, f64)> = rows
        .iter()
        .map(|r| (r.tabs as f64, r.isolated_modelled_bytes as f64))
        .collect();
    let (_, shared_slope) = least_squares(&shared_points);
    let (_, isolated_slope) = least_squares(&isolated_points);
    let slope_ratio = if shared_slope > 0.0 {
        isolated_slope / shared_slope
    } else if isolated_slope > 0.0 {
        f64::INFINITY
    } else {
        1.0
    };
    // The at-maximum figures come from the row with the largest
    // tab count, wherever it sits; callers need not sort rows.
    let at_max_row = rows.iter().max_by_key(|row| row.tabs);
    let (shared_at_max, isolated_at_max, tabs_at_max) = match at_max_row {
        Some(row) => (
            row.shared_modelled_bytes,
            row.isolated_modelled_bytes,
            row.tabs,
        ),
        None => (0, 0, 0),
    };
    let ratio_at_max = if shared_at_max > 0 {
        isolated_at_max as f64 / shared_at_max as f64
    } else {
        1.0
    };
    SlopeReport {
        shared_slope_bytes_per_tab: shared_slope,
        isolated_slope_bytes_per_tab: isolated_slope,
        slope_ratio,
        shared_at_max_bytes: shared_at_max,
        isolated_at_max_bytes: isolated_at_max,
        ratio_at_max,
        tabs_at_max,
    }
}

/// Shared infrastructure bytes per isolated heap that the slope
/// gate would require: solving
/// `(tabs*tab + tabs*(infra + fixed_isolated)) /
///  (tabs*tab + infra + fixed_shared) == target_ratio` for
/// `infra`. This is a sensitivity model, not a measurement: it
/// answers how much duplicated shared runtime (builtins, code,
/// fonts) isolated heaps would need to carry for the 1.5x gate
/// to pass at a given marginal tab size. Returns infinity when
/// `tabs <= target_ratio`, where no finite duplication wins.
pub fn shared_infra_bytes_for_ratio(
    tabs: f64,
    marginal_tab_bytes: f64,
    fixed_shared_bytes: f64,
    fixed_isolated_bytes_per_heap: f64,
    target_ratio: f64,
) -> f64 {
    if tabs <= target_ratio {
        return f64::INFINITY;
    }
    let numerator = target_ratio * (tabs * marginal_tab_bytes + fixed_shared_bytes)
        - tabs * marginal_tab_bytes
        - tabs * fixed_isolated_bytes_per_heap;
    (numerator / (tabs - target_ratio)).max(0.0)
}

/// Per-origin accounting row: what a budget enforcer would be
/// charged for this origin in shared mode, against the modelled
/// footprint of the same work in both modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OriginAccounting {
    /// Origin id in the shared heap.
    pub origin_id: u16,
    /// Accounted bytes (`live_bytes`): the enforceable figure.
    pub accounted_bytes: usize,
    /// Shared-mode modelled bytes for this origin's arena.
    pub shared_modelled_bytes: usize,
    /// Isolated-mode modelled bytes for the same tab's heap,
    /// the ground-truth stand-in.
    pub isolated_modelled_bytes: usize,
}

/// Whole-heap accounting residual for the Bet-1 accounting gate.
#[derive(Debug, Clone, PartialEq)]
pub struct AccountingReport {
    /// Per-origin rows, in isolated-heap order.
    pub origins: Vec<OriginAccounting>,
    /// Total accounted bytes across origins and interned arena.
    pub total_accounted_bytes: usize,
    /// Total modelled footprint bytes (shared heap).
    pub total_modelled_bytes: usize,
    /// Total traced payload bytes (shared heap).
    pub total_traced_bytes: usize,
    /// Modelled minus accounted: the unattributed residual.
    pub residual_bytes: usize,
    /// Residual as a fraction of modelled bytes.
    pub residual_fraction: f64,
}

/// Compare shared-mode accounting against isolated ground truth.
/// Rows pair shared origins with isolated heaps by position:
/// `build_shared_heap` assigns origin ids in corpus order and
/// `build_isolated_heaps` returns one heap per tab in corpus
/// order (each isolated heap's own origin id is 1, so ids cannot
/// be the pairing key). Row modelled figures are arena contents
/// only, on both sides; heap-level fixed structure is in the
/// totals, not the rows.
pub fn accounting_report(shared: &VortexHeap, isolated: &[VortexHeap]) -> AccountingReport {
    let mut shared_ids: Vec<u16> = shared.arena_map().keys().copied().collect();
    shared_ids.sort_unstable();
    let mut origins: Vec<OriginAccounting> = Vec::with_capacity(isolated.len());
    for (index, heap) in isolated.iter().enumerate() {
        let isolated_modelled_bytes: usize = heap
            .arena_map()
            .values()
            .map(OriginArena::modelled_bytes)
            .sum();
        let (origin_id, accounted, shared_modelled) = match shared_ids.get(index) {
            Some(&origin_id) => match shared.arena_map().get(&origin_id) {
                Some(arena) => (origin_id, arena.live_bytes, arena.modelled_bytes()),
                None => (origin_id, 0, 0),
            },
            None => (0, 0, 0),
        };
        origins.push(OriginAccounting {
            origin_id,
            accounted_bytes: accounted,
            shared_modelled_bytes: shared_modelled,
            isolated_modelled_bytes,
        });
    }
    let total_modelled_bytes = shared.modelled_bytes();
    let total_accounted_bytes = shared.total_live_bytes();
    let residual_bytes = total_modelled_bytes.saturating_sub(total_accounted_bytes);
    let residual_fraction = if total_modelled_bytes > 0 {
        residual_bytes as f64 / total_modelled_bytes as f64
    } else {
        0.0
    };
    AccountingReport {
        origins,
        total_accounted_bytes,
        total_modelled_bytes,
        total_traced_bytes: shared.traced_payload_bytes(),
        residual_bytes,
        residual_fraction,
    }
}

/// Nearest-rank percentile of microsecond samples. `pct` is
/// clamped to `0..=100`; empty input reads 0.
pub fn percentile(samples_us: &[u64], pct: f64) -> u64 {
    if samples_us.is_empty() {
        return 0;
    }
    let mut sorted: Vec<u64> = samples_us.to_vec();
    sorted.sort_unstable();
    let pct = pct.clamp(0.0, 100.0);
    let rank = (pct / 100.0 * sorted.len() as f64).ceil() as usize;
    let index = rank.saturating_sub(1).min(sorted.len() - 1);
    sorted[index]
}

/// Foreground frame-gap attribution under background-origin
/// allocation bursts. Both runs tick the same synthetic frames
/// (touch a rooted foreground cell, record the gap); the burst
/// run additionally allocates garbage in a background origin and
/// collects that origin every `collect_every` frames, on the
/// same thread and the same `&mut VortexHeap` the engine uses —
/// which is precisely the current design's pause behaviour to
/// attribute. Excess p95 is burst p95 minus control p95.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PauseReport {
    /// Foreground frames ticked per run.
    pub foreground_frames: usize,
    /// Background collections performed in the burst run.
    pub background_collects: usize,
    /// Burst-run frame gap p50, microseconds.
    pub gap_p50_us: u64,
    /// Burst-run frame gap p95, microseconds.
    pub gap_p95_us: u64,
    /// Burst-run frame gap maximum, microseconds.
    pub gap_max_us: u64,
    /// Control-run frame gap p95, microseconds.
    pub control_p95_us: u64,
    /// Burst-run frame gap p95 over collect frames only,
    /// microseconds: the frames a background collection can
    /// actually stall, which the overall p95 dilutes away when
    /// collects are rare.
    pub collect_frame_p95_us: u64,
    /// Burst p95 minus control p95, microseconds.
    pub excess_p95_us: u64,
    /// Summed background collection durations, microseconds.
    pub background_collect_total_us: u64,
}

/// Run the pause-attribution measurement described on
/// `PauseReport`. Frame counts are the caller's; durations are
/// wall-clock and belong in a release binary (see ADR method).
pub fn measure_background_pause(
    foreground_cells: usize,
    background_garbage_per_burst: usize,
    frames: usize,
    collect_every: usize,
) -> PauseReport {
    fn run(
        foreground_cells: usize,
        burst: usize,
        frames: usize,
        collect_every: usize,
        with_bursts: bool,
    ) -> (Vec<u64>, Vec<u64>, usize, u64) {
        let mut heap = VortexHeap::new();
        let foreground = heap.new_origin();
        let background = heap.new_origin();
        let mut root = None;
        for _ in 0..foreground_cells.max(1) {
            let key = heap.alloc_in(foreground, TaggedCell::string("x".repeat(128), foreground));
            heap.arena(foreground).add_root(key);
            if root.is_none() {
                root = Some(key);
            }
        }
        let collect_every = collect_every.max(1);
        let mut gaps: Vec<u64> = Vec::with_capacity(frames);
        let mut collect_gaps: Vec<u64> = Vec::new();
        let mut collects = 0usize;
        let mut collect_total_us: u64 = 0;
        for frame in 0..frames {
            let start = Instant::now();
            if let Some(key) = root {
                std::hint::black_box(heap.get(key).map(|cell| cell.size));
            }
            let mut collected = false;
            if with_bursts && frame % collect_every == 0 {
                for _ in 0..burst {
                    let _ =
                        heap.alloc_in(background, TaggedCell::string("y".repeat(256), background));
                }
                let collect_start = Instant::now();
                let _ = heap.collect_origin(background);
                collect_total_us += collect_start.elapsed().as_micros() as u64;
                collects += 1;
                collected = true;
            }
            let gap = start.elapsed().as_micros() as u64;
            gaps.push(gap);
            if collected {
                collect_gaps.push(gap);
            }
        }
        (gaps, collect_gaps, collects, collect_total_us)
    }

    let (burst_gaps, collect_gaps, collects, collect_total_us) = run(
        foreground_cells,
        background_garbage_per_burst,
        frames,
        collect_every,
        true,
    );
    let (control_gaps, _, _, _) = run(
        foreground_cells,
        background_garbage_per_burst,
        frames,
        collect_every,
        false,
    );
    let gap_p95_us = percentile(&burst_gaps, 95.0);
    let control_p95_us = percentile(&control_gaps, 95.0);
    PauseReport {
        foreground_frames: frames,
        background_collects: collects,
        gap_p50_us: percentile(&burst_gaps, 50.0),
        gap_p95_us,
        gap_max_us: burst_gaps.iter().copied().max().unwrap_or(0),
        control_p95_us,
        collect_frame_p95_us: percentile(&collect_gaps, 95.0),
        excess_p95_us: gap_p95_us.saturating_sub(control_p95_us),
        background_collect_total_us: collect_total_us,
    }
}

/// Checkpoint write/restore timing over repeated round-trips of
/// one heap. Byte counts are exact; durations are wall-clock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CheckpointTiming {
    /// Serialised snapshot size in bytes.
    pub snapshot_bytes: usize,
    /// Modelled footprint of the checkpointed heap, bytes.
    pub heap_modelled_bytes: usize,
    /// Traced payload bytes of the checkpointed heap.
    pub heap_traced_bytes: usize,
    /// Serialise duration p50 over the repeats, microseconds.
    pub write_p50_us: u64,
    /// Restore duration p50 over the repeats, microseconds.
    pub restore_p50_us: u64,
    /// Rounds measured (each round writes once and restores once).
    pub repeats: usize,
}

/// Time `repeats` serialise/restore round-trips of `heap`.
pub fn measure_checkpoint(
    heap: &VortexHeap,
    repeats: usize,
) -> Result<CheckpointTiming, CheckpointError> {
    let repeats = repeats.max(1);
    let mut write_us: Vec<u64> = Vec::with_capacity(repeats);
    let mut restore_us: Vec<u64> = Vec::with_capacity(repeats);
    let mut snapshot_bytes = 0usize;
    for _ in 0..repeats {
        let start = Instant::now();
        let bytes = serialise_heap(heap)?;
        write_us.push(start.elapsed().as_micros() as u64);
        snapshot_bytes = bytes.len();
        let start = Instant::now();
        let restored = restore_heap(&bytes)?;
        restore_us.push(start.elapsed().as_micros() as u64);
        // A restore that changes accounted bytes is a corrupt
        // round-trip, not a measurement result.
        if restored.total_live_bytes() != heap.total_live_bytes() {
            return Err(CheckpointError::Corrupt(
                "checkpoint round-trip changed accounted bytes".to_string(),
            ));
        }
    }
    Ok(CheckpointTiming {
        snapshot_bytes,
        heap_modelled_bytes: heap.modelled_bytes(),
        heap_traced_bytes: heap.traced_payload_bytes(),
        write_p50_us: percentile(&write_us, 50.0),
        restore_p50_us: percentile(&restore_us, 50.0),
        repeats,
    })
}

/// Verdict for one pre-registered gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GateVerdict {
    /// Threshold met.
    Pass,
    /// Between target and kill threshold (accounting only):
    /// the strong claim dies, the weak claim may live.
    Marginal,
    /// Kill threshold crossed; the audit consequence applies.
    Fail,
    /// No measurement exists to judge (empty input).
    NotMeasurable,
}

/// Slope gate: pass only when both the marginal-slope ratio and
/// the at-maximum ratio clear `SLOPE_KILL_RATIO`.
pub fn slope_gate(report: &SlopeReport) -> GateVerdict {
    if report.tabs_at_max == 0 {
        return GateVerdict::NotMeasurable;
    }
    if report.slope_ratio >= SLOPE_KILL_RATIO && report.ratio_at_max >= SLOPE_KILL_RATIO {
        GateVerdict::Pass
    } else {
        GateVerdict::Fail
    }
}

/// Accounting gate: pass at or under the target residual,
/// marginal to the kill threshold, fail above it.
pub fn accounting_gate(report: &AccountingReport) -> GateVerdict {
    if report.total_modelled_bytes == 0 {
        return GateVerdict::NotMeasurable;
    }
    if report.residual_fraction <= ACCOUNTING_TARGET_RESIDUAL {
        GateVerdict::Pass
    } else if report.residual_fraction <= ACCOUNTING_KILL_RESIDUAL {
        GateVerdict::Marginal
    } else {
        GateVerdict::Fail
    }
}

/// Checkpoint gate: restore p50 and write ratio against the
/// pre-registered limits, the ratio taken against modelled heap
/// bytes (the generous reading; the ADR also reports the traced
/// ratio).
pub fn checkpoint_gate(timing: &CheckpointTiming) -> GateVerdict {
    if timing.heap_modelled_bytes == 0 || timing.repeats == 0 {
        return GateVerdict::NotMeasurable;
    }
    let ratio = timing.snapshot_bytes as f64 / timing.heap_modelled_bytes as f64;
    if timing.restore_p50_us <= CHECKPOINT_RESTORE_P50_LIMIT_US
        && ratio <= CHECKPOINT_WRITE_LIMIT_RATIO
    {
        GateVerdict::Pass
    } else {
        GateVerdict::Fail
    }
}

/// Pause gate: background collections may add at most one frame
/// budget of excess p95 gap on the frames they run on (collect-
/// frame p95 minus control p95). A report with no background
/// collection measured nothing to judge.
pub fn pause_gate(report: &PauseReport) -> GateVerdict {
    if report.foreground_frames == 0 || report.background_collects == 0 {
        return GateVerdict::NotMeasurable;
    }
    let collect_excess = report
        .collect_frame_p95_us
        .saturating_sub(report.control_p95_us);
    if collect_excess <= FRAME_BUDGET_US {
        GateVerdict::Pass
    } else {
        GateVerdict::Fail
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corpus_is_deterministic_and_rotates_archetypes() {
        let first = mixed_corpus(10, 42);
        let second = mixed_corpus(10, 42);
        assert_eq!(first, second);
        // Five archetypes rotate: tab 0 and tab 5 share an
        // archetype family but draw different seeded profiles.
        assert_ne!(first[0].live_strings, first[5].live_strings);
        assert!(first.iter().all(|tab| !tab.live_strings.is_empty()));
        assert!(first.iter().all(|tab| !tab.garbage_strings.is_empty()));
        assert!(first.iter().all(|tab| !tab.shape_props.is_empty()));
        // No payload[length] can overflow the u16 cell size.
        assert!(first
            .iter()
            .flat_map(|tab| tab.live_strings.iter().chain(tab.garbage_strings.iter()))
            .all(|&len| len <= u16::MAX as usize));
    }

    #[test]
    fn footprint_rows_agree_on_traced_and_grow_shared() {
        let corpus = mixed_corpus(4, 7);
        let rows = footprint_rows(&corpus, &[1, 2, 4]);
        assert_eq!(rows.len(), 3);
        for row in &rows {
            // Same cells in both modes: traced payloads match
            // exactly; modelled totals differ only by the
            // per-heap structure each mode carries.
            assert_eq!(row.shared_traced_bytes, row.isolated_traced_bytes);
            assert!(row.shared_modelled_bytes > row.shared_traced_bytes);
            assert!(row.isolated_modelled_bytes > row.isolated_traced_bytes);
        }
        assert!(rows[2].shared_modelled_bytes > rows[0].shared_modelled_bytes);
    }

    #[test]
    fn slope_report_recovers_synthetic_slopes() {
        let rows = vec![
            FootprintRow {
                tabs: 1,
                shared_modelled_bytes: 1_000,
                isolated_modelled_bytes: 2_000,
                shared_traced_bytes: 900,
                isolated_traced_bytes: 900,
            },
            FootprintRow {
                tabs: 2,
                shared_modelled_bytes: 2_000,
                isolated_modelled_bytes: 4_000,
                shared_traced_bytes: 1_900,
                isolated_traced_bytes: 1_900,
            },
            FootprintRow {
                tabs: 3,
                shared_modelled_bytes: 3_000,
                isolated_modelled_bytes: 6_000,
                shared_traced_bytes: 2_900,
                isolated_traced_bytes: 2_900,
            },
        ];
        let report = slope_report(&rows);
        assert!((report.shared_slope_bytes_per_tab - 1_000.0).abs() < 1e-9);
        assert!((report.isolated_slope_bytes_per_tab - 2_000.0).abs() < 1e-9);
        assert!((report.slope_ratio - 2.0).abs() < 1e-9);
        assert!((report.ratio_at_max - 2.0).abs() < 1e-9);
        assert_eq!(slope_gate(&report), GateVerdict::Pass);
    }

    #[test]
    fn gate_verdicts_follow_pre_registered_thresholds() {
        // Slope: equal slopes fail the 1.5x kill ratio.
        let flat = SlopeReport {
            shared_slope_bytes_per_tab: 1_000.0,
            isolated_slope_bytes_per_tab: 1_000.0,
            slope_ratio: 1.0,
            shared_at_max_bytes: 30_000,
            isolated_at_max_bytes: 30_000,
            ratio_at_max: 1.0,
            tabs_at_max: 30,
        };
        assert_eq!(slope_gate(&flat), GateVerdict::Fail);
        let empty = SlopeReport {
            shared_slope_bytes_per_tab: 0.0,
            isolated_slope_bytes_per_tab: 0.0,
            slope_ratio: 1.0,
            shared_at_max_bytes: 0,
            isolated_at_max_bytes: 0,
            ratio_at_max: 1.0,
            tabs_at_max: 0,
        };
        assert_eq!(slope_gate(&empty), GateVerdict::NotMeasurable);

        // Accounting: target, marginal band, kill band.
        let accounting_at = |fraction: f64| AccountingReport {
            origins: Vec::new(),
            total_accounted_bytes: 900,
            total_modelled_bytes: 1_000,
            total_traced_bytes: 900,
            residual_bytes: (fraction * 1_000.0) as usize,
            residual_fraction: fraction,
        };
        assert_eq!(accounting_gate(&accounting_at(0.10)), GateVerdict::Pass);
        assert_eq!(accounting_gate(&accounting_at(0.20)), GateVerdict::Marginal);
        assert_eq!(accounting_gate(&accounting_at(0.21)), GateVerdict::Fail);

        // Checkpoint: both limits bind.
        let timing = CheckpointTiming {
            snapshot_bytes: 1_500,
            heap_modelled_bytes: 1_000,
            heap_traced_bytes: 900,
            write_p50_us: 10,
            restore_p50_us: CHECKPOINT_RESTORE_P50_LIMIT_US,
            repeats: 5,
        };
        assert_eq!(checkpoint_gate(&timing), GateVerdict::Pass);
        let slow = CheckpointTiming {
            restore_p50_us: CHECKPOINT_RESTORE_P50_LIMIT_US + 1,
            ..timing
        };
        assert_eq!(checkpoint_gate(&slow), GateVerdict::Fail);

        // Pause: one frame budget of excess p95 is the limit.
        let pause = PauseReport {
            foreground_frames: 100,
            background_collects: 10,
            gap_p50_us: 1,
            gap_p95_us: 2,
            gap_max_us: 3,
            control_p95_us: 1,
            collect_frame_p95_us: 2,
            excess_p95_us: FRAME_BUDGET_US,
            background_collect_total_us: 10,
        };
        assert_eq!(pause_gate(&pause), GateVerdict::Pass);
        let stalled = PauseReport {
            collect_frame_p95_us: FRAME_BUDGET_US + 2,
            ..pause
        };
        assert_eq!(pause_gate(&stalled), GateVerdict::Fail);
        // No background collection measured: nothing to judge,
        // even with a zero excess gap.
        let idle = PauseReport {
            background_collects: 0,
            ..pause
        };
        assert_eq!(pause_gate(&idle), GateVerdict::NotMeasurable);
    }

    #[test]
    fn footprint_rows_report_clamped_count_and_slope_uses_max_row() {
        // A requested count above the corpus length measures the
        // whole corpus and reports that clamped count.
        let corpus = mixed_corpus(2, 7);
        let rows = footprint_rows(&corpus, &[99]);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].tabs, 2);

        // slope_report takes at-maximum figures from the largest
        // tab count, not from wherever the last row sits.
        let rows = vec![
            FootprintRow {
                tabs: 3,
                shared_modelled_bytes: 3_000,
                isolated_modelled_bytes: 6_000,
                shared_traced_bytes: 2_900,
                isolated_traced_bytes: 2_900,
            },
            FootprintRow {
                tabs: 1,
                shared_modelled_bytes: 1_000,
                isolated_modelled_bytes: 2_000,
                shared_traced_bytes: 900,
                isolated_traced_bytes: 900,
            },
        ];
        let report = slope_report(&rows);
        assert_eq!(report.tabs_at_max, 3);
        assert_eq!(report.shared_at_max_bytes, 3_000);
        assert_eq!(report.isolated_at_max_bytes, 6_000);
    }

    #[test]
    fn shared_infra_for_ratio_matches_hand_solution() {
        // tabs=30, tab=1000, no fixed overheads, target 1.5:
        // infra = (1.5*30000 - 30000) / (30 - 1.5) = 15000/28.5.
        let infra = shared_infra_bytes_for_ratio(30.0, 1_000.0, 0.0, 0.0, 1.5);
        assert!((infra - 15_000.0 / 28.5).abs() < 1e-9);
        // At or below the target ratio of tabs, no finite
        // duplication can win.
        assert!(shared_infra_bytes_for_ratio(1.5, 1_000.0, 0.0, 0.0, 1.5).is_infinite());
    }

    #[test]
    fn percentile_uses_nearest_rank() {
        let samples: Vec<u64> = (1..=100).collect();
        assert_eq!(percentile(&samples, 0.0), 1);
        assert_eq!(percentile(&samples, 50.0), 50);
        assert_eq!(percentile(&samples, 95.0), 95);
        assert_eq!(percentile(&samples, 100.0), 100);
        assert_eq!(percentile(&[], 95.0), 0);
    }

    #[test]
    fn accounting_report_residual_is_positive_and_bounded() {
        let corpus = mixed_corpus(3, 7);
        let shared = build_shared_heap(&corpus);
        let isolated = build_isolated_heaps(&corpus);
        let report = accounting_report(&shared, &isolated);
        assert_eq!(report.origins.len(), 3);
        // Accounted and traced agree (both sum cell sizes); the
        // residual is exactly the modelled overhead above them.
        assert_eq!(report.total_accounted_bytes, report.total_traced_bytes);
        assert!(report.residual_bytes > 0);
        assert!(report.residual_fraction > 0.0 && report.residual_fraction < 1.0);
        let origin_sum: usize = report.origins.iter().map(|o| o.accounted_bytes).sum();
        assert_eq!(origin_sum, report.total_accounted_bytes);
    }

    #[test]
    fn checkpoint_measurement_round_trips_a_corpus_heap() {
        let corpus = mixed_corpus(2, 11);
        let heap = build_shared_heap(&corpus);
        let timing = measure_checkpoint(&heap, 3).unwrap();
        assert!(timing.snapshot_bytes > 0);
        assert_eq!(timing.repeats, 3);
        assert!(timing.heap_modelled_bytes >= timing.heap_traced_bytes);
    }

    #[test]
    fn checkpoint_measurement_propagates_object_rejection() {
        let mut heap = VortexHeap::new();
        let id = heap.new_origin();
        let object = crate::value::object::JsObject::new("Object");
        let _ = heap.alloc_in(id, TaggedCell::object(object, id));
        assert!(matches!(
            measure_checkpoint(&heap, 1),
            Err(CheckpointError::UnsupportedObjectCell { .. })
        ));
    }

    #[test]
    fn pause_measurement_counts_collects_and_orders_percentiles() {
        let report = measure_background_pause(4, 8, 20, 5);
        assert_eq!(report.foreground_frames, 20);
        // Frames 0, 5, 10, 15 burst and collect.
        assert_eq!(report.background_collects, 4);
        assert!(report.gap_p50_us <= report.gap_p95_us);
        assert!(report.gap_p95_us <= report.gap_max_us);
        assert!(report.collect_frame_p95_us <= report.gap_max_us);
    }
}
