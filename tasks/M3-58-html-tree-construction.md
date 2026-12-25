---
id: M3-58
title: Raise the HTML parser score: tree construction
status: done
branch: task/M3-58
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on:
  - M3-43
owns:
  - crates/spiral-fmt/
  - crates/spiral-dom/
  - tests/parser-wpt/baseline.tsv
  - docs/architecture.md
  - README.md
  - gates/M3.md
  - tasks/M3-58-html-tree-construction.md
  - CHANGELOG.md
accept:
  - "cargo run --release --manifest-path tests/parser-wpt/Cargo.toml"
  - "just check"
---

# M3-58 — Raise the HTML parser score: tree construction

The parser passes 693 of 1513 WPT cases (45.8%). `README.md` calls tree
construction "the main remaining gap", but no open task owned it: M3-43
fixed crashes only.

## Goal

1. Work through the failing suites in `tests/parser-wpt/baseline.tsv`,
   largest first (tests16, tests19, tests20), until every insertion mode
   in the HTML standard is implemented or named as a gap.
2. Raise the baseline in the same PR as each change. State a target
   before starting, from a count of which causes account for the
   failures.
3. SVG and MathML elements get their own namespaces.
4. A page that declares no encoding and is not valid UTF-8 falls back to
   an older encoding, as the standard suggests, rather than showing
   replacement marks (found in M3-59).
5. Void elements in `<head>` (`link`, `meta`, `base`) must not stay on
   the open-elements stack: following siblings currently nest inside
   them in the DOM (found in M3-51/M3-52; the stylesheet and image
   walks recurse to compensate).

**Target (stated before starting, 2026-12-25).** Baseline is
693/1513. A cause count over the verbose harness run
(`.agent/wpt-before.txt`, reproduced in the Result): ~505 tree
failures carry an expected `<!DOCTYPE html>` first line the harness
dump cannot render, ~55 carry a foreign-namespace marker
(`<svg svg>`) it also cannot render, and ~61 tokenizer failures are
unsupported initial states / expected token kinds the DOM adapter
cannot verify — those are harness-rendering gaps, not parser gaps,
and are ticketed below as follow-ups. Of the remainder, the largest
reachable causes are: nested `<body>` creation and head voids
(~15 in tests1), formatting-element reconstruction before block
elements plus heading/list-item/option auto-closing (~20),
comment placement before `<html>` and bogus comments (~11),
empty raw-text character tokens (~7), frameset modes (~4),
plaintext (~3), script-data double-escape (~15 in tests16),
lowercase `<!doctype` leaving a stray `>` text node (real parser
bug behind ~100 doctype-labelled failures, though the dump line
still caps those cases), and numeric-reference overflow/C1
replacement plus attribute-name case/duplicates (~25 tokenizer).
Target: **at least 740/1513 (+47)**, with the parser fixes above
landing whether or not the harness can score them.

## Reachability

Every page load, in the window and the PNG slice. The harness calls
`spiral-fmt` directly.

## Result

Done. HTML tree construction completed to the full
WHATWG insertion-mode set (initial through
after-after-frameset, in-table foster parenting,
in-select-in-table, in-template) with SVG/MathML foreign
content in its own namespaces (`crates/spiral-fmt/src/html/tree.rs`,
`crates/spiral-fmt/src/html/tokeniser.rs`,
`crates/spiral-fmt/src/html/fragment.rs`,
`crates/spiral-fmt/src/html/token.rs`,
`crates/spiral-fmt/src/cursor.rs`,
`crates/spiral-fmt/src/encoding.rs`; `crates/spiral-dom`). New
`crates/spiral-fmt/tests/tree_construction.rs`; WPT parser
harness baseline refreshed.

Hand-in note: the headless Ember run completed the
implementation and verification edits, then died on an
auto-rejected permission prompt at its CHANGELOG edit,
before writing hand-in artifacts. The orchestrator
verified the worktree as left (harness + `just check`
below), flipped `status: done`, added the CHANGELOG entry,
and hand-committed unchanged agent work.

Commands run (orchestrator, in this worktree, macOS):

- `cargo run --release --manifest-path tests/parser-wpt/Cargo.toml`
  — **851/1513 (56.2%)**, up from 693/1513. Baseline
  `tests/parser-wpt/baseline.tsv` refreshed in this PR.
- `just check` — ALL GREEN (fmt, clippy `-D warnings`,
  workspace tests, build, orphan-exports, doc-drift).

Docs updated in `owns:` scope: `docs/architecture.md`
spiral-fmt row, `gates/M3.md` measurement row, `README.md`.

Fix round (2026-12-25, cross-vendor review of PR #185): fixed
all five blocking items, plus the review's small guards that
sit inside `owns:`.

- `tokeniser.rs`: `state_markup_declaration_open` compares
  `DOCTYPE` on ASCII bytes (`rest.as_bytes()`) instead of
  slicing the `&str` at byte 7, which panicked when byte 7
  fell inside a multi-byte character after `<!`.
- Rawtext/RCDATA/script-data entry is now builder-driven:
  `tokenise_into` no longer switches the tokeniser for every
  rawtext start tag it emits. `TreeBuilder::enter_rawtext`
  switches the tokeniser and increments `rawtext_depth` only
  at HTML insertion sites (`insert_head_element`, the
  `plaintext`/`textarea`/`xmp`/`iframe`/`noembed` arms, and
  the in-table `script`/`style` arm), so foreign elements
  (including self-closing SVG `title`/`style`/`script` and
  SVG `title` as an HTML integration point) and tags ignored
  by `InSelect`/`InFrameset` never hijack the tokeniser.
- `</button>` no longer calls `clear_up_to_last_marker()`
  (a `<button>` start tag inserts no marker), so it cannot
  steal an enclosing cell's or template's marker.
- `</noframes>` now pops the element in `InFrameset`,
  `AfterFrameset` and `AfterAfterFrameset`
  (`pop_noframes_element`), so a following `<frame>` lands
  in the frameset and `</frameset>` still closes it.
- `in_scope` and `node_in_scope_extra` share
  `is_scope_boundary`, which recognises SVG `foreignObject`,
  `desc`, `title` and MathML `mi`, `mo`, `mn`, `ms`, `mtext`,
  `annotation-xml` by namespace as scope boundaries.
- Small review guards: an in-body `<form>` inside a
  `<template>` no longer overwrites the outer form pointer;
  `InSelectInTable` start/end arms only reprocess after
  actually closing a `<select>` (no non-progress recursion).
  Stale M4.4.1 comments in `tokeniser.rs`, `tree.rs` and
  `fragment.rs` were corrected.
- Regression tests added in
  `crates/spiral-fmt/tests/tree_construction.rs` for each
  blocking item above.
- `tests/parser-wpt/Cargo.lock` (refreshed by the initial
  implementation's harness run) remains in this PR as
  previously recorded; this fix round changed no lockfile.

Commands run (fix round, in this worktree, macOS):

- `bash scripts/doctor.sh` — healthy.
- `cargo test -p spiral-fmt --test tree_construction` —
  27 passed (8 new regression tests).
- `cargo test -p spiral-fmt -p spiral-dom` — pass
  (including the 27 tree-construction tests).
- `cargo fmt --all` — applied after the first `just check`
  stopped on fmt diffs in the new code.
- `cargo run --release --manifest-path tests/parser-wpt/Cargo.toml`
  — pass, **851/1513 (56.2%)**, unchanged from the baseline
  in this PR (the harness cannot render the foreign-content
  cases these fixes change; the regression tests above pin
  them at the `parse_html` surface).
- `just check` — **ALL GREEN** (fmt, clippy `-D warnings`,
  workspace tests, build, orphan-exports, doc-drift). The
  first full attempt hit the tool time limit during the
  wiring audit and was re-run to completion.
