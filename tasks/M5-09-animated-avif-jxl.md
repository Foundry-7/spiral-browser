---
id: M5-09
title: Animated AVIF and JPEG XL sequences
status: todo
branch:
agent:
depends_on:
  - M4-01
  - M3-52
owns:
  - crates/spiral-imagedecoder/
  - crates/spiral-browser/src/bin/spiral-renderer.rs
  - crates/spiral-browser/tests/page_images.rs
  - docs/decisions/
  - tasks/M5-09-animated-avif-jxl.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-imagedecoder animated_"
  - "cargo test -p spiral-browser --test page_images avif_sequence"
  - "just check"
---

# M5-09 — Animated AVIF and JPEG XL sequences

## Goal

1. Extend the M4-01 frame scheduler to animated AVIF image sequences and
   JPEG XL animations: container/timing/blend/disposal semantics, loop count,
   bounded frame cache and decode-ahead, and the same viewport/reduced-motion
   pausing as M4-01.
2. Use the existing vetted `avif-rust`/`zenjxl-decoder` stacks where they
   expose sequence decoding; if they do not, choose a vetted pure-Rust
   alternative under the licence/fuzz gate or record a no-go ADR with a
   named follow-up task instead of silently skipping frames.
3. Keep still AVIF/JXL output byte-identical, enforce pre-allocation bounds
   on every sequence frame, and add fuzz targets for the new sequence paths.
4. Prove animated AVIF and JXL fixtures advance frames and loop correctly in
   `page_images.rs`.

## Reachability

Renderer `load_page_images` → `spiral-imagedecoder` sequence decode →
shared animation clock → Frame → window. Prove with `animated_`
decoder tests and a `page_images` AVIF-sequence case.

## Result

_Not started._
