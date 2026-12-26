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
  - crates/spiral-browser/src/bin/spiral-renderer.rs
  - crates/spiral-browser/tests/find_hidden_text.rs
  - tasks/M3-42-find-skips-hidden-text.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser find_skips_hidden_text"
  - "cargo test -p spiral-browser --test find_hidden_text"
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

`main.rs --window` → find bar (`window.rs`) → IPC `FindText` → `RendererSession::find_text` (`spiral-renderer.rs`) → `FindSession::set_query_with_stylesheet` → `find_in_dom_with_stylesheet` (using `retained.stylesheet`). In-process fixture/MCP sessions without a retained stylesheet (`mcp.rs`) → `FindSession::set_query` → `find_in_dom`.

## Result

- Updated `crates/spiral-browser/src/bin/spiral-renderer.rs`:
  - Wired `retained.stylesheet` into `RendererSession::find_text` via `FindSession::set_query_with_stylesheet` (falling back to an empty `Stylesheet` when no retained stylesheet is present), removing `collect_inline_stylesheet` re-parsing from the windowed renderer path.
- Updated `crates/spiral-browser/src/find.rs`:
  - Added `find_in_dom_with_stylesheet` and `FindSession::set_query_with_stylesheet` so callers with a retained `Stylesheet` can resolve `display: none` against the full page stylesheet (including linked and `@import` sheets).
  - Made `collect_text_nodes`, `collect_inline_stylesheet_into`, and `collect_element_text` iterative with explicit `Vec<NodeId>` stacks (pruning `display: none` subtrees in `collect_text_nodes` without descending into hidden children) to avoid recursive walks over deep DOMs.
  - Kept `collect_inline_stylesheet` only for callers without a retained stylesheet (`find_in_dom`, `FindSession::set_query`, and `mcp::PageSession::find_text` for trusted fixture/in-process sessions), with `split_css_rules` rule-level recovery and `css_type_applies` / `style_media_applies` gating.
  - Added unit tests `find_recovers_valid_rules_around_unsupported_at_rules`, `find_ignores_non_css_and_non_screen_style_blocks`, and `find_with_stylesheet_skips_external_hidden_text` alongside `find_skips_hidden_text`.
- Added `crates/spiral-browser/tests/find_hidden_text.rs`:
  - Added `windowed_find_uses_retained_stylesheet_for_hidden_text` driving `ShellApp::find_text` through real renderer processes to verify: (a) linked stylesheet `.hidden { display: none }` hides text on the windowed path, (b) `media="print"` and CSP-blocked `<style>` blocks do not hide text, and (c) inline `display: none`, `<style>` rules, and UA-hidden elements (`title`, `style`, `script`, `template`) remain skipped.
- Updated `CHANGELOG.md` and `docs/product-feature-map.md` (moved `M3-42` back to Shipped).
- Checks run after the final edit:
  - `cargo test -p spiral-browser find_skips_hidden_text` — passed.
  - `cargo test -p spiral-browser --test find_hidden_text` — passed.
  - `just check` — passed.
