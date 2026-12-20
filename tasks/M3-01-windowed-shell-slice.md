---
id: M3-01
title: Windowed shell slice (winit, macOS first)
status: claimed
branch: task/M3-01
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on:
  - M2-14
owns:
  - crates/spiral-browser/
  - crates/spiral-ui/
  - crates/spiral-theme/
  - docs/research/
  - docs/decisions/
accept:
  - "cargo test -p spiral-browser"
  - "cargo deny check"
  - "just check"
---

# M3-01 — Windowed shell slice (winit, macOS first)

First windowed browser (PLAN M3): winit shell on macOS with a screenshot gate on the GitHub-hosted macOS runner, rendering through the existing retained display list / tile seam. Includes the recorded live-wiring leftovers from M2-18..M2-31: current-origin supply into `AuthorizeCall` at the navigate seam, redirect-final URL supply (ADR 0017/0018 seams), signals extractor from the live pipeline into `PageSignals`, ask-budget default pricing as the shell decision (ADR 0018), and the agent settings surface (provider picker consumption of models.dev `CatalogueSource`/`refresh_error`, Bonsai component install UX). Exit: window opens, named fixture corpus renders, screenshot gate green in CI.
