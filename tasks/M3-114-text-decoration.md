---
id: M3-114
title: text-decoration resolution and painting
status: todo
branch:
agent:
depends_on:
  - M3-78
owns:
  - crates/spiral-gyre/
  - crates/spiral-paint/
  - tests/layout-wpt/
  - tasks/M3-114-text-decoration.md
accept:
  - "cargo run --release --manifest-path tests/layout-wpt/Cargo.toml"
  - "just check"
---

# M3-114 — text-decoration resolution and painting

Leftover from M3-78 (M3-13 backlog addition). The CSS
parser accepts `text-decoration` (an e2e test parses
`a:hover { text-decoration: underline; }`) but Gyre
does not resolve it and paint draws no decoration:
underlines, overlines, line-throughs, their colours
and styles, and propagation of a decoration through
descendant inline content (painted from the
decorating element's colour, through the text ink)
are all missing.

## Goal

- Resolve `text-decoration-line`/`-style`/`-color`/
  `-thickness` (and the shorthand) in `ResolvedStyle`,
  inherited per spec (decorations propagate to
  descendants' text without the descendants
  redecorating).
- Paint underline/overline/line-through per text line
  at the font-derived offsets, in the decoration
  colour (defaulting to the text colour).

## Reachability

Renderer cascade → paint text. Proof: paint unit
tests asserting the decoration rects over a laid-out
line, plus a layout-wpt case (underlined text against
a border-bottom reference).

## Result

_Not started._
