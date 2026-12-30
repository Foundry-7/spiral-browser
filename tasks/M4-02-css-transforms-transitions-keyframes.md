---
id: M4-02
title: CSS transforms, transitions and keyframe animations
status: todo
branch:
agent:
depends_on:
  - M3-113
owns:
  - crates/spiral-gyre/
  - crates/spiral-core/src/lib.rs
  - crates/spiral-paint/
  - crates/spiral-render/
  - crates/spiral-browser/src/bin/spiral-renderer.rs
  - crates/spiral-browser/tests/page_animation.rs
  - tasks/M4-02-css-transforms-transitions-keyframes.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-gyre animation"
  - "cargo test -p spiral-browser --test page_animation"
  - "just check"
---

# M4-02 — CSS transforms, transitions and keyframe animations

## Goal

1. Resolve CSS `transform` (matrix/translate/translateX/Y/scale/rotate/skew)
   and `transform-origin` into paint-time `Transform` ops with the correct
   stacking context, hit-testing and overflow-clip interaction.
2. Parse `@keyframes`, `animation-*` and `transition-*`; compute interpolated
   values on the renderer presentation clock, including opacity and transform
   interpolation, delays, iteration/direction/fill modes, and
   `prefers-reduced-motion` suppression.
3. Drive repaints only while an animation is active; static pages remain
   unchanged and no animation work runs without a presented viewport.
4. Web Animations API scripting, scroll-driven timelines and View Transitions
   are out of scope here and owned by M5-01/M5-02.

## Integration sketch

Renderer resolves transitions/keyframes against the retained DOM and style
cache, ticks them on the presentation clock shared with M4-01, and presents
frames through the existing Frame IPC path (protocol bump only if a new
message is added). No script origin, network or sandbox rule changes.

## Reachability

`main.rs --window` → renderer cascade (`ResolvedStyle`) → `spiral-paint`
transform/layer ops → `SoftwareRenderer` → Frame → window. Prove with a
loopback page animating transform and opacity via `@keyframes` and a
transition, plus reduced-motion and stacking-order cases in
`page_animation.rs`.

## Result

_Not started._
