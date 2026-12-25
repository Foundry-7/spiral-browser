---
id: M3-42
title: Find-in-page counts text the page does not show
status: todo
branch:
agent:
depends_on:
  - M3-40
owns:
  - crates/spiral-browser/src/find.rs
  - crates/spiral-browser/src/mcp.rs
  - crates/spiral-browser/src/window.rs
  - crates/spiral-browser/src/bin/spiral-renderer.rs
  - crates/spiral-browser/tests/find_hidden_text.rs
  - tasks/M3-42-find-skips-hidden-text.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser find_skips_hidden_text"
  - "just check"
---

# M3-42 — Find-in-page counts text the page does not show

Found in M3-40. `find_in_dom` in `crates/spiral-browser/src/find.rs`
searches every text node, including those in `title`, `style` and
`script`. The first match for a word in the title is therefore one the
reader cannot see.

## Goal

1. Find-in-page skips text inside `display: none` elements.
2. A test named `find_skips_hidden_text` checks a word that is in both
   the title and the body.

## Reachability

`main.rs --window` → find bar → `FindSession::set_query`.

## Result

_Not started._
