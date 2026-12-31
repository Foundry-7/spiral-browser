---
id: M4-01
title: Animated image playback — GIF, APNG and WebP
status: todo
branch:
agent:
depends_on:
  - M3-52
  - M3-71
  - M3-87
owns:
  - crates/spiral-imagedecoder/
  - crates/spiral-core/src/lib.rs
  - crates/spiral-render/
  - crates/spiral-browser/src/bin/spiral-renderer.rs
  - crates/spiral-browser/tests/page_images.rs
  - tasks/M4-01-image-animation.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-imagedecoder animation"
  - "cargo test -p spiral-browser --test page_images animation"
  - "just check"
---

# M4-01 — Animated image playback: GIF, APNG and WebP

## Goal

1. Decode every frame of GIF, APNG (PNG `acTL`/`fcTL`/`fdAT`) and animated
   WebP with disposal, blend, delay and loop semantics, behind the same
   pre-allocation size gate and per-image frame/memory budget as M3-52.
2. Drive animation from a shared presentation clock in the renderer and
   repaint only while an animated image is in the presented viewport;
   respect `prefers-reduced-motion` by pausing on the first frame and stop
   decoding completely when the image leaves the document or renderer.
3. Keep static-image paths byte-identical; malformed frame chains and
   oversized frame counts fail closed with named errors and a fuzz target
   per new decoder.
4. Animated AVIF and JPEG XL sequences are out of scope here and owned by
   M5-09.

## Integration sketch

Renderer decode path (`spiral-imagedecoder` → image store → display list)
stays inside the sandboxed renderer. Frame ticks use the existing Frame IPC
path and its pixel budget; if an animation clock message is added to
`spiral-ipc`, bump `PROTOCOL_VERSION` and keep the existing length/FNV
checks. No new network or file access.

## Reachability

`main.rs --window` → renderer `load_page_images` → animated decode →
presentation clock → frame reparsed/painted → window present. Prove with
`page_images.rs` loopback pages for GIF, APNG and animated WebP, including
loop, disposal and reduced-motion cases.

## Result

_Not started._
