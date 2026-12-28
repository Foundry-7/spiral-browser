---
id: M3-93
title: Table layout formatter for the table display values
status: todo
branch:
agent:
depends_on:
  - M3-41
owns:
  - crates/spiral-gyre/
  - tests/layout-wpt/
  - tasks/M3-93-table-layout.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-gyre table_layout"
  - "just check"
---

# M3-93 — Table layout formatter for the table display values

M3-41 gave the table-internal elements their HTML
Standard default `display` values (`table`, `table-row`,
`table-cell`, …; §15.3.8), but Gyre has no table
formatter: those boxes currently format as ordinary
block containers, so cells stack vertically instead of
forming rows and columns. The values resolve (and
author `display` rules see the standard defaults), but
the table model itself is missing.

## Goal

1. A table formatting context in Gyre: `table-row-group`/
   `table-row` boxes lay their `table-cell` children out
   in columns, `caption` participates as its own row,
   and column widths resolve from cell contents,
   specified widths and `col`/`colgroup` widths.
2. `border-spacing` (default 2px) and cell padding
   (default 1px, already in the UA sheet) are honoured;
   `border-collapse` may stay unimplemented if recorded
   here as a subset.
3. Coordinate tests named for the table formatter pin
   cell positions/sizes for at least a plain grid,
   spanning cells (`colspan`/`rowspan`) if supported,
   and a table with a caption; a layout-wpt reftest
   covers the same ground visually.

## Reachability

`main.rs` (PNG slice and `--window`) → layout, for
every page containing a `table` element, once the
formatter dispatches on the table display values in
`layout_element`.

## Result

_Not started._
