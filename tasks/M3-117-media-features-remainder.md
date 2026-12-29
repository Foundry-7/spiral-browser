---
id: M3-117
title: Remaining media features (scripting, overflow)
status: todo
branch:
agent:
depends_on:
  - M3-78
owns:
  - crates/spiral-gyre/
  - tasks/M3-117-media-features-remainder.md
accept:
  - "cargo test -p spiral-gyre --lib media_"
  - "just check"
---

# M3-117 — Remaining media features (scripting, overflow)

Leftover from M3-78. The media evaluator now covers
range syntax and the discrete features with known
engine values (resolution, grid, monochrome,
color-index, color-gamut, update, dynamic-range,
inverted-colors, forced-colors, environment-blending,
prefers-reduced-transparency, scan, horizontal/
vertical, device-* aliases). Still evaluating false:

- `scripting` (`none`/`enabled`/`initial-only`):
  needs a truthful answer per entry point — page
  scripts run in the renderer (M3-24), but the slice
  pipeline and direct `resolve()` callers do not run
  them; evaluate against a media-context field rather
  than a constant.
- `overflow-block` / `overflow-inline` (viewport
  scrollability per axis): Spiral scrolls vertically;
  horizontal overflow behaviour needs deciding against
  the shell's actual scroll model.

## Goal

- `MediaContext` carries the scripting state the
  layout entry point knows, and `scripting` evaluates
  from it (well-formed unknown contexts stay false).
- `overflow-block`/`overflow-inline` evaluate from
  the shell's scroll capabilities.

## Reachability

Layout-entry media baking (`LayoutEngine`) → cascade.
Proof: `media_` unit tests in `spiral-gyre::style`
covering both features in bare and valued forms.

## Result

_Not started._
