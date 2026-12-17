//! Timing bench for the M2-17 gates. Run in release mode:
//!
//!   cargo run --release --manifest-path benches/memory-bench/Cargo.toml
//!
//! Prints TSV: metric, value. Wall-clock only — byte metrics are
//! the job of `tests/memory-spike` and its gated baseline.
//! Repeats are large enough that p50s survive debug-adjacent
//! noise; never quote these numbers without the machine and
//! build mode recorded alongside them (see the ADR).

use std::error::Error;

use spiral_vortex::gc::measurement::{
    build_shared_heap, measure_background_pause, measure_checkpoint, mixed_corpus,
};

fn main() -> Result<(), Box<dyn Error>> {
    let corpus = mixed_corpus(30, 42);
    let shared = build_shared_heap(&corpus);
    println!("live_cells\t{}", shared.total_live_count());
    println!(
        "empty_heap_modelled_bytes\t{}",
        spiral_vortex::gc::heap::VortexHeap::new().modelled_bytes()
    );

    let checkpoint = measure_checkpoint(&shared, 25)?;
    println!("checkpoint_snapshot_bytes\t{}", checkpoint.snapshot_bytes);
    println!(
        "checkpoint_heap_modelled_bytes\t{}",
        checkpoint.heap_modelled_bytes
    );
    println!(
        "checkpoint_heap_traced_bytes\t{}",
        checkpoint.heap_traced_bytes
    );
    println!("checkpoint_write_p50_us\t{}", checkpoint.write_p50_us);
    println!("checkpoint_restore_p50_us\t{}", checkpoint.restore_p50_us);
    println!("checkpoint_repeats\t{}", checkpoint.repeats);

    let pause = measure_background_pause(32, 1024, 3000, 60);
    println!("pause_frames\t{}", pause.foreground_frames);
    println!("pause_background_collects\t{}", pause.background_collects);
    println!("pause_gap_p50_us\t{}", pause.gap_p50_us);
    println!("pause_gap_p95_us\t{}", pause.gap_p95_us);
    println!("pause_gap_max_us\t{}", pause.gap_max_us);
    println!("pause_control_p95_us\t{}", pause.control_p95_us);
    println!("pause_collect_frame_p95_us\t{}", pause.collect_frame_p95_us);
    println!("pause_excess_p95_us\t{}", pause.excess_p95_us);
    println!(
        "pause_background_collect_total_us\t{}",
        pause.background_collect_total_us
    );
    Ok(())
}
