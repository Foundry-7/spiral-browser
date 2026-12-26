---
id: M3-41
title: Headings look like body text, and some block elements are inline
status: claimed
branch: task/M3-41
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on:
  - M3-40
owns:
  - crates/spiral-gyre/
  - crates/spiral-browser/src/window.rs
  - crates/spiral-browser/tests/
  - tasks/M3-41-remaining-default-styles.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-gyre html_default_styles"
  - "just check"
---

# M3-41 — Headings look like body text, and some block elements are inline

Found in M3-40. The built-in stylesheet (`builtin_user_agent_stylesheet`
in `crates/spiral-gyre/src/style.rs`) sets only `display`, and only for
some elements. Headings are the size of body text, blocks have no
margins, and `main`, `figure`, `blockquote`, `pre`, `form` and others
are inline.

Separately, an unknown keyword such as `display: bogus` is kept as the
display type, because `resolve_display_value` accepts any keyword. CSS
drops an invalid declaration.

## Goal

1. The HTML standard's default display, font sizes and margins apply to
   the elements Gyre can lay out.
2. An unknown `display` keyword is ignored.
3. A test named `html_default_styles` checks both.
4. Reference images that change are regenerated and looked at.
5. `white-space` works, and `pre` uses it. Plain-text pages (M3-59,
   `text_document` in `slice.rs`) then use it too, in place of padding
   for indentation.

## Reachability

`main.rs` (PNG slice and `--window`) → layout, for every page.

## Result

_Not started._
