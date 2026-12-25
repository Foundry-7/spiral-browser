---
id: M3-42
title: Find-in-page counts text the page does not show
status: done
branch: task/M3-42
agent: antigravity-cli/gemini-4-hydrogen-medium
depends_on:
  - M3-40
owns:
  - crates/spiral-browser/src/find.rs
  - crates/spiral-browser/src/mcp.rs
  - crates/spiral-browser/src/window.rs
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

`main.rs --window` → find bar (`window.rs` / `spiral-renderer.rs`) → `FindSession::set_query` → `find_in_dom`.

## Result

- Updated `crates/spiral-browser/src/find.rs`:
  - `find_in_dom` now collects in-document `<style>` rules via `collect_inline_stylesheet` and passes the resulting `Stylesheet` into `collect_text_nodes`.
  - `collect_text_nodes` checks `spiral_gyre::ResolvedStyle::resolve(dom, id, stylesheet).display == "none"` on element nodes and returns early without descending into `display: none` subtrees (skipping UA-hidden tags such as `title`, `style`, `script`, `head`, `template`, as well as inline `style="display: none"` and `<style>`-hidden elements).
  - Added the `find_skips_hidden_text` test covering a word present in `<title>`, `<style>`, `<script>`, `<template>`, inline `display: none`, class-hidden `display: none`, and visible `<body>` text, verifying both `find_in_dom` and `FindSession::set_query`.
- Updated `CHANGELOG.md` under `### Fixed`, and moved `M3-42` from Open to Shipped in `docs/product-feature-map.md` (named by `scripts/audit-doc-drift.sh`, per `AGENTS.md` §4).
- Leftovers: none for `find_in_dom` over `Dom` (UA defaults, inline `style`, and `<style>` blocks are covered; externally linked stylesheets live on `retained.stylesheet` in `spiral-renderer.rs` rather than on `Dom`).
- Checks run after the final edit:
  - `cargo test -p spiral-browser find_skips_hidden_text` — passed (`1 passed; 0 failed`).
  - `just check` — passed (`ALL GREEN`: fmt, clippy, workspace tests, build, orphan-exports, tool-coverage, doc-drift).
