---
id: M2-14
title: Tiled rendering — layout-to-paint glue and picture cache
status: claimed
branch: task/M2-14
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on:
  - M1-03
owns:
  - crates/spiral-paint/
  - crates/spiral-render/
  - crates/spiral-gyre/
  - crates/spiral-browser/
  - crates/spiral-theme/
  - crates/spiral-ui/
accept:
  - "cargo test -p spiral-paint -p spiral-render -p spiral-gyre"
  - "just check"
---

# M2-14 — Tiled rendering — layout-to-paint glue and picture cache

Retained display list generated from real Gyre output (replacing the hand-built hello-world list), dirty-rect invalidation, and a tile/picture cache above the software renderer — the architecture WebRender, Chromium, and Ladybird converged on independently. vello_cpu may sit behind the tile interface as interim rasterizer; wgpu 31 pinned hard if touched. Display-list diffing only if the tile cache needs it. M1-03 screenshot fixture is the regression gate. Finishing spiral-theme system-preference detection (the stubbed System arm) lands here too, as windowed-shell surface work.
