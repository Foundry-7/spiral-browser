---
id: M3-58
title: Raise the HTML parser score: tree construction
status: claimed
branch: task/M3-58
agent: antigravity-cli/gemini-4-hydrogen-medium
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

## Reachability

Every page load, in the window and the PNG slice. The harness calls
`spiral-fmt` directly.

## Result

_Not started._
