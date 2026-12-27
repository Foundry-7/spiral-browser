---
id: M3-41
title: Headings look like body text, and some block elements are inline
status: done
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

`main.rs` (PNG slice and `--window`) → slice/renderer
rendering → `LayoutEngine::layout` → `ResolvedStyle::resolve`
with the built-in UA sheet, plus the `white-space` handling
in Gyre's inline/measure paths, for every page. Plain-text
pages still get their indentation from `text_document`'s
padding until M3-92 rewires that (see Result).

## Result

**Done.** The built-in UA stylesheet now carries the HTML
Standard's suggested defaults (§15.3) for the elements
Gyre can lay out:

- Display: the flow/section/list block tags (including
  `main`, `figure`, `blockquote`, `pre`, `form`,
  `address`, `fieldset`, `figcaption`, `hgroup`,
  `search`, `listing`, `plaintext`, `xmp`, `center` and
  the list containers), `li` as `list-item`, the
  table-internal display values, `input`/`button`/
  `select`/`textarea` as `inline-block`, and
  `dialog:not([open])` as `none`.
- Sizes and margins: heading font sizes as percentages
  of the parent size (h1 200% … h6 67%) with the
  standard block margins, `body` margins of 8px,
  paragraph/flow margins of 1em, `blockquote`/`figure`
  inline margins of 40px, list margins and 40px start
  padding (0 for a list nested in a list), `dd` start
  margin, `hr` and `fieldset`/`legend` box defaults,
  cell padding and `th` bold, `big`/`small`/`sub`/`sup`
  font-size keywords (relative keywords now compute in
  style resolution), `address` italic, `center`
  centred text and `mark` colours. Margins stated in
  `em` in the standard are pixel equivalents at each
  element's default font size, because `spiral-fmt`
  drops `em` units to bare numbers today; that unit
  carrying is owned by M3-78.
- Unknown `display` (and `white-space`) keywords are
  dropped at collection, so an earlier valid rule still
  wins; a `var()` substitution landing on an unknown
  keyword behaves as `unset`, as CSS requires.
- `white-space` is a resolved, inherited property.
  Layout, intrinsic sizing and the flex/grid text paths
  consume it: `normal`/`nowrap` collapse (a `nowrap`
  container does not wrap), `pre` as a container preserves
  spaces, tabs (8-column stops) and segment breaks without
  wrapping, `pre-wrap` wraps with preserved spaces,
  `pre-line` preserves breaks with collapsed spaces, and
  `break-spaces` follows `pre-wrap` with breaks after
  preserved runs. `pre`, `listing`, `plaintext` and `xmp`
  default to `pre`; `textarea` to `pre-wrap`; `nobr` to
  `nowrap`. A nested `nowrap`/`pre` inside a wrapping
  container can still split at its leaves (per-leaf
  soft-break gating owned by M3-78).

Reference images: `alpha-slice.png` and `beta-slice.png`
were regenerated through `screenshot_png` (a temporary
harness test, deleted afterwards) and `page-fonts.png` /
`page-forms.png` through their ignored
`SPIRAL_SCREENSHOT_OUT` capture tests; all four were
viewed — large bold headings with paragraph margins in
alpha/beta, and the fonts/forms showcases intact. The
screenshot-gate comment in `window.rs` records the
regeneration. Three owned browser tests that hard-coded
the old zero-margin geometry were adjusted to it
(`text_layout`, `window_forms` ink bands, `window_scroll`
body margin), without changing what they assert. The two
`docs/product-feature-map.md` rows that listed M3-41 as
open were moved to shipped, as the doc-drift audit
requires.

Checks run:

- `cargo test -p spiral-gyre html_default_styles`:
  passes (1 test). On the old code the unknown-keyword
  and default-style assertions fail.
- `cargo test -p spiral-gyre`: all pass, including the
  new `pre_preserves_whitespace_in_layout` and
  intrinsic `white-space` tests.
- `cargo test -p spiral-browser --test text_layout`,
  `--test window_forms tab_password_post_and_submit_button`
  and `--test window_scroll` (after the fixture
  adjustments above): all pass.
- `just check`: ALL GREEN — fmt, clippy `-D warnings`,
  the workspace build and test suites, both
  orphan-export audits and the doc-drift audit.

Review round 1 fixes (PR #202):

- `dl` no longer gets the HTML Standard's 40px
  start padding: `dir, menu, ol, ul` carry
  `padding-left: 40px` only, while `dl` keeps its
  1em block margins and `dd` keeps its 40px start
  margin (`style.rs` UA sheet; `html_default_styles`
  now asserts `dl` padding-left 0).
- Consecutive preserved-mode segment breaks split
  across text nodes are no longer lost: the inline
  collector counts pending breaks, and a
  newline-only text node after an unconsumed break
  emits the blank line (`push_blank_leaf`);
  `pre_preserves_whitespace_in_layout` covers
  `<pre>a\n<span>\n</span>b</pre>` as lines
  `["a", "", "b"]`.

Checks run for the fix round:

- `cargo test -p spiral-gyre html_default_styles`:
  passes (1 test).
- `cargo test -p spiral-gyre
  pre_preserves_whitespace_in_layout`: passes.
- `cargo test -p spiral-gyre`: all pass (88 unit
  tests, 38 layout_completeness, 6 layout_tests,
  surface tests).
- `cargo test -p spiral-browser --test text_layout`,
  `--test window_forms tab_password_post_and_submit_button`
  and `--test window_scroll`: all pass.
- `just check`: ALL GREEN after `cargo fmt --all`
  (fmt, clippy `-D warnings`, workspace build and
  test suites, both orphan-export audits, doc-drift
  audit 0 findings).

Review round 2 fixes (PR #202):

- A leading preserved segment break in a newline-only
  text node is no longer dropped: the inline collector
  emits a blank leaf when a single empty segment ends
  with a segment break and no leaf has been emitted
  yet (`inline.rs`), so `<pre><span>\n</span>a</pre>`
  lays out as lines `["", "a"]`;
  `pre_preserves_whitespace_in_layout` covers it.
- `select` and `textarea` now default to
  `inline-block` in the UA sheet (`input, button,
  select, textarea`), mirrored in `tag_default_display`;
  `html_default_styles` asserts both.
- Nested `nowrap`/`pre` ownership is recorded under
  M3-78 instead of an ownerless subset note: soft
  wrapping is still decided by the container mode, so
  a nested `nowrap`/`pre` inside a wrapping container
  can still split at its leaves (leftover below), and
  the `nowrap`/`pre` no-wrap claims in `inline.rs`,
  `measure.rs`, this Result and `CHANGELOG.md` are
  qualified to the container/`nowrap`-mode run they
  describe.

Checks run for this fix round:

- `bash scripts/doctor.sh`: healthy.
- `cargo test -p spiral-gyre html_default_styles`:
  passes (1 test).
- `cargo test -p spiral-gyre
  pre_preserves_whitespace_in_layout`: passes.
- `cargo test -p spiral-gyre`: all pass (88 unit
  tests, 1 edge-size surface, 38 layout_completeness,
  1 layout-engine surface, 6 layout_tests).
- `cargo test -p spiral-browser --test text_layout`,
  `--test window_forms tab_password_post_and_submit_button`
  and `--test window_scroll`: all pass (window_scroll
  12 passed, 1 ignored capture test).
- `cargo fmt --all`, then `just check`: ALL GREEN
  (fmt, clippy `-D warnings`, workspace build and
  test suites, both orphan-export audits, doc-drift
  audit 0 findings).

Left over:

- Plain-text pages still fake indentation with padding
  in `text_document` (`slice.rs` was outside this
  task's `owns:`): M3-92.
- The table display values resolve but format as block
  containers; there is no table formatter yet: M3-93.
- `em`-relative UA margins do not scale with an
  author-changed `font-size` while `spiral-fmt` drops
  units: M3-78.
- A nested `nowrap`/`pre` inside a wrapping container
  can still split at its leaves, because soft wrapping
  is decided by the container mode rather than per
  leaf: M3-78.
