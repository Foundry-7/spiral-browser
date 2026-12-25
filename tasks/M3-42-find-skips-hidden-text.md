---
id: M3-42
title: Find-in-page counts text the page does not show
status: blocked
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
  - Added `find_in_dom_with_stylesheet` and `FindSession::set_query_with_stylesheet` so callers with a retained `Stylesheet` can resolve `display: none` against the full page stylesheet (including linked and `@import` sheets).
  - Fixed mixed-validity `<style>` recovery (review blocker 2): `collect_inline_stylesheet` now splits CSS into top-level rule chunks via `split_css_rules` and parses each chunk individually, so an unsupported rule (`@font-face`, `@keyframes`, etc.) no longer discards supported rules in the same `<style>` block.
  - Fixed `<style>` `type`/`media` gating and document-order collection (review blocker 3): `collect_inline_stylesheet_into` now walks the DOM in pre-order and honours `css_type_applies` (absent, empty, or `text/css`) and `style_media_applies` (absent, empty, or comma list containing `all` or `screen`), matching `spiral-renderer.rs`.
  - Added unit tests `find_recovers_valid_rules_around_unsupported_at_rules`, `find_ignores_non_css_and_non_screen_style_blocks`, and `find_with_stylesheet_skips_external_hidden_text` alongside `find_skips_hidden_text`.
- Blocked on `owns:` scope for review blocker 1:
  - Reason: wiring `retained.stylesheet` into `RendererSession::find_text` requires editing `crates/spiral-browser/src/bin/spiral-renderer.rs`, adding a user-driven linked-stylesheet test through `ShellApp::find_text` requires editing `crates/spiral-browser/tests/` (e.g. `crates/spiral-browser/tests/page_styles.rs`), or deferring the wiring requires creating a new `tasks/M3-*.md` file. None of those paths are in `tasks/M3-42-find-skips-hidden-text.md`'s `owns:`.
  - Next action: widen `owns:` on `tasks/M3-42-find-skips-hidden-text.md` (on `main`) to include `crates/spiral-browser/src/bin/spiral-renderer.rs` and `crates/spiral-browser/tests/page_styles.rs` (or `crates/spiral-browser/tests/page_subresources.rs`), or add a follow-up task on `main` that owns the `spiral-renderer.rs` wiring and integration test.
- Checks run after the final code edit:
  - `cargo test -p spiral-browser --lib find::` — passed (`8 passed; 0 failed`).
  - `cargo test -p spiral-browser find_skips_hidden_text` — passed (`1 passed; 0 failed`).
  - `just check` — passed (`ALL GREEN`: fmt, clippy, workspace tests, build, orphan-exports, tool-coverage, doc-drift).
