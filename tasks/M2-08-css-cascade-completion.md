---
id: M2-08
title: CSS cascade completion — origins, inheritance, var() and calc()
status: done
branch: task/M2-08
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on:
  - M1-01
owns:
  - crates/spiral-fmt/src/css/
  - crates/spiral-gyre/src/style.rs
  - crates/spiral-gyre/src/lib.rs
accept:
  - "cargo test -p spiral-fmt -p spiral-gyre"
  - "just check"
---

# M2-08 — CSS cascade completion — origins, inheritance, var() and calc()

Cascade origins and ordering (UA/user/author/importance layers), inheritance, custom properties with var() substitution, and calc()/math-function resolution in computed values. Vendor-prefix handling stays minimal and documented. WPT css-cascade/css-variables subsets gate the work.

## Result

Implemented inside `owns:` only (`crates/spiral-fmt/src/css/`,
`crates/spiral-gyre/src/style.rs`, `crates/spiral-gyre/src/lib.rs`):

- **Parser/tokeniser (`spiral-fmt`):** `--custom` names tokenise as one
  case-preserved ident (previously the dashes were dropped and names
  lower-cased), `-vendor` idents are single tokens, `+5`/`-.5` are
  signed numbers, and `:nth-child(2n+1)` argument reconstruction keeps
  its `+`. Values parse `calc()`/`min()`/`max()`/`clamp()`/`var()` with
  `+ - * /` operator parts, bare parenthesised groups, commas as
  function-arg separators (so `repeat(3, 1fr)`, `minmax()`, `rgb()` and
  grid `/` shorthands parse from CSS for the first time) and
  case-sensitive custom property names (empty `--x:;` is an empty
  token list). Added `Declaration::parse_list` for inline `style="…"`
  attributes with CSS declaration error recovery.
- **Cascade (`spiral-gyre::style`):** rewritten around a declaration
  pool with the full sort key — origin/importance tranches (UA normal
  < user normal < author normal incl. inline style < author
  `!important` < user `!important` < UA `!important`), cascade layers
  (`@layer` statement/block/nested/anonymous, reversed for
  `!important`, unlayered strongest for normal), inline flag,
  specificity, source order. Shorthands expand into longhands in the
  pool (held back when they contain `var()`, expanded after
  substitution), so shorthand-vs-longhand order follows source order
  in both directions. A built-in UA stylesheet encodes the previous
  tag-based `display` defaults as rules; `ResolvedStyle::resolve`
  keeps its signature and adds that UA sheet, and new
  `CascadeStylesheets` + `ResolvedStyle::resolve_with_stylesheets`
  (re-exported from `spiral_gyre`) expose all three origins.
  CSS-wide keywords `inherit`/`initial`/`unset`/`revert`/
  `revert-layer` resolve including origin/layer rollback.
- **Inheritance:** `font-size`, `line-height`, `text-align` and all
  custom properties inherit computed values down the ancestor chain;
  percentage font size/line height compute to lengths at the
  declaring element (unitless line height inherits as a number), so
  `measure::text_metrics_for` does not re-apply percentages.
- **`var()`:** substitution at computed-value time on the declaring
  element, fallbacks (including nested `var()`), undefined/cyclic
  references becoming guaranteed-invalid (`unset` behaviour, fallback
  at the use site still applies), case-sensitive names, and
  declaration-site resolution for inherited custom properties
  (`--derived` on a parent does not re-resolve against a child's
  `--base`).
- **`calc()`/`min()`/`max()`/`clamp()`:** folded at computed-value
  time (after `var()` substitution) for homogeneous length,
  percentage or number operands with `*`/`/` typing, nested
  functions and parenthesised groups, including inside list values
  such as grid templates. Mixed length/percentage sums, units the
  parser does not reduce to px, type errors and division by zero are
  invalid at computed-value time and behave as `unset`.
- **Selectors:** structural pseudo-classes (`:root`, first/last/only
  child and of-type, the `nth-*` family, `:empty`) now match against
  the tree (previously every pseudo-class matched every element);
  dynamic/unsupported pseudo-classes and pseudo-elements never match
  a real element. Conditional at-rules other than `@layer` (`@media`,
  `@supports`, …) are documented as not evaluated — resolution has no
  media context.
- **Vendor prefixes (minimal, documented in `style.rs`):** a
  prefixed property whose remainder is a known property aliases it
  in the same cascade slot; `display: -webkit-flex` /
  `-webkit-inline-flex` / `-webkit-box` and
  `position: -webkit-sticky` alias their modern keywords. Legacy
  `grid-*-gap` names map to `gap`/`row-gap`/`column-gap`.

Commands run (each as its own call):

- `bash scripts/doctor.sh` — healthy (all checks ok).
- `cargo test -p spiral-fmt` — first run failed one pre-existing test
  (`pseudo_class_with_arg`: `2n+1` lost its sign under signed-number
  tokenising); fixed in the selector balanced-group reader, re-run
  passes (111 unit tests).
- `cargo test -p spiral-fmt -p spiral-gyre` — passes (fmt 111 unit +
  integration suites; gyre unit tests green).
- `just check` — first run failed `cargo fmt --check` (formatting of
  the new code only); ran `cargo fmt --all`. Second run failed clippy
  with two errors in the new `style.rs`
  (`unnecessary_to_owned`, `field_reassign_with_default`); fixed both,
  verified with `cargo clippy --locked -p spiral-gyre --all-targets --
  -D warnings` (clean).
- `just check` (final, after the last test additions and a
  `cargo fmt --all`) — **ALL GREEN**: fmt, clippy `-D warnings`,
  full workspace tests (gyre 52 unit tests incl. 26 new cascade/var/
  calc tests, fmt 111 unit tests), build, orphan-exports audit
  (`spiral-gyre OK (32 symbols, all wired)`), tool-coverage and
  doc-drift audits.

Cross-vendor review round 1 (DeepSeek) found one blocker by
probing the cascade sort against Cascade 5 §6.1: layers were
compared before element-attached (inline) styles, so an inline
`!important` lost to a layered `!important`. Fixed in
`compare_entries` (inline before layers) with regression tests
for both important and normal inline-vs-layered cases.
Non-blocking notes accepted: `revert` rollback is by tranche
(importance-adjusted origin rollback is unverified — recorded
here rather than changed blind), `:not()`/`:is()` do not match
(unknown pseudo-classes never match; implementing `:not`
needs compound-selector matching in gyre), and the WPT harness
gap below.

No WPT css-cascade/css-variables harness number is claimed: no such
harness exists in the repo yet, so the subsets named in the task are
covered by the authored colocated tests above rather than a
percentage. Left open (documented in `style.rs`): `@media`/`@supports`
evaluation (no media context in `resolve`), mixed length-percentage
`calc()` (needs a containing block at computed-value time, which
style resolution does not have — downstream modules outside `owns:`
would also need to consume a length-percentage value), non-px units
inside `calc()` beyond the parser's existing px reduction, empty
`var()` fallbacks (indistinguishable after comma-dropping), and
user/UA stylesheets in full `LayoutEngine::layout` (the origin API is
at style-resolution level; threading it through `LayoutCtx` needs
`block.rs`, outside `owns:`).
