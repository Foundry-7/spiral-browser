---
id: M5-04
title: CSS Color HDR and dynamic-range controls
status: todo
branch:
agent:
depends_on:
  - M4-06
  - M5-03
owns:
  - crates/spiral-fmt/
  - crates/spiral-gyre/
  - crates/spiral-paint/
  - tests/layout-wpt/
  - tasks/M5-04-css-color-hdr.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-gyre hdr_color"
  - "cargo run --release --manifest-path tests/layout-wpt/Cargo.toml"
  - "just check"
---

# M5-04 — CSS Color HDR and dynamic-range controls

## Goal

1. Follow the W3C CSS Color HDR Module Level 1 draft (March 2026): parse
   and compute `color()` HDR spaces `rec2100-pq`, `rec2100-hlg`,
   `rec2100-linear` plus `ictcp()`/`jzazbz()`/`jzczhz()` and `hdr-color()`
   as the spec stabilises; anchor SDR/HDR compositing at the draft's
   reference-white rule and keep colour values absolute XYZ internally.
2. Ship the already-shipping controls first: user preference
   `dynamic-range-limit` (`standard`, `no-limit`, `constrained`,
   `dynamic-range-limit-mix()`), respecting the user-level HDR brightness
   cap and the `dynamic-range` media query from M5-03; never expose numeric
   headroom (privacy requirement in the spec).
3. Validate against the WPT `css/css-color-hdr` subset where available and
   record unimplemented draft features as named gaps with owning tasks;
   include a user stylesheet/accessibility check for capping HDR brightness.
4. Prove wide-gamut/HDR colour interpolation, compositing and limiting via
   `hdr_color` Gyre tests and a layout-wpt HDR case; SDR fallback stays
   byte-identical to M4-06 output.

## Reachability

`spiral-fmt` value parsing → Gyre cascade/computed colour → paint/
`spiral-render` compositor with M4-05/M5-03 HDR surface → Frame → window.
Prove with `hdr_color` unit tests and layout-wpt case.

## Result

_Not started._
