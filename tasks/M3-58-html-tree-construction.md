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
`tokeniser.rs`, `fragment.rs`, `token.rs`, `cursor.rs`,
`encoding.rs`; `crates/spiral-dom`). New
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
