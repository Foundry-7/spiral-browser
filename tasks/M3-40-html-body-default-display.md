---
id: M3-40
title: Headings and paragraphs share a line, and the title is drawn
status: todo
branch:
agent:
depends_on:
  - M3-39
owns:
  - crates/spiral-gyre/
  - crates/spiral-browser/src/window.rs
  - crates/spiral-browser/tests/
  - tasks/M3-40-html-body-default-display.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-gyre html_defaults"
  - "just check"
---

# M3-40 — Headings and paragraphs share a line, and the title is drawn

Found in M3-39. The built-in stylesheet (`USER_AGENT_CSS` in
`crates/spiral-gyre/src/style.rs`) does not make `html` and `body`
blocks, so they are inline and the headings and paragraphs directly
inside them are placed side by side. It does not hide `head`, `title`,
`style` or `script` either, so their text is laid out and drawn in the
page. `alpha-slice.png` shows both.

## Goal

1. `html` and `body` are blocks, and `head` and other elements HTML
   never displays are `display: none`, in both the stylesheet and
   `tag_default_display`.
2. A test named `html_defaults` checks that a heading and a paragraph
   in `body` stack, and that the title is not laid out.
3. Reference images that change are regenerated and looked at.

## Reachability

`main.rs` (PNG slice and `--window`) → layout, for every page.

## Result

_Not started._
