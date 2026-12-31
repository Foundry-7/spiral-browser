---
id: M5-01
title: Web Animations API and scroll-driven timelines
status: todo
branch:
agent:
depends_on:
  - M4-02
  - M3-91
owns:
  - crates/spiral-vortex/
  - crates/spiral-gyre/
  - crates/spiral-paint/
  - crates/spiral-browser/src/bin/spiral-renderer.rs
  - crates/spiral-browser/tests/page_animation.rs
  - tasks/M5-01-web-animations-scroll-timelines.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-vortex animation"
  - "cargo test -p spiral-browser --test page_animation scroll"
  - "just check"
---

# M5-01 — Web Animations API and scroll-driven timelines

## Goal

1. Implement the Web Animations API subset used by modern sites:
   `Element.animate()`, `Animation` (`play`/`pause`/`finish`/`cancel`,
   `currentTime`, `playbackRate`, `playState`, `finished`/`ready` promises,
   `effect`), `KeyframeEffect` with keyframes/easing/iterations/fill, and
   `document.getAnimations()`; share the timing model with M4-02's engine.
2. CSS scroll-driven timelines now Baseline: `scroll-timeline`,
   `view-timeline` and their `-name`/axis/inset longhands, `animation-timeline`
   with `scroll()`/`view()`, and `animation-range` start/end; progress is
   recomputed from scroll position on the renderer clock without a JS scroll
   listener.
3. Respect `prefers-reduced-motion` and avoid running work for animations
   outside the viewport; script-created animations obey the same bounded
   per-frame budget and are traceable to their originating script.
4. View Transitions are M5-02; synchronous `flush` side effects and full CSS
   easing parity are documented deviations if not covered.

## Reachability

Vortex `Element.animate`/timeline bindings → shared animation engine in
Gyre/paint → renderer scroll offsets from existing scroll state → Frame →
window. Prove with Vortex `animation` tests and `page_animation.rs` scroll
timeline case.

## Result

_Not started._
