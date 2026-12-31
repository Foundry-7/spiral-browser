---
id: M3-129
title: Fallback beyond the bundle for uncovered scripts
status: claimed
branch: task/M3-129
agent: opencode/openrouter/~deepseek/deepseek-flash-latest
depends_on:
  - M3-69
owns:
  - crates/spiral-gyre/
  - crates/spiral-render/
  - crates/spiral-sandbox/
  - crates/spiral-browser/tests/page_fonts.rs
  - docs/decisions/
  - tasks/M3-129-fallback-beyond-bundle.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test page_fonts"
  - "just check"
---

# M3-129 — Fallback beyond the bundle for uncovered scripts

M3-69 (ADR 0054) kept the bundled font set and no system-font reads, so
text in scripts the bundle does not cover (CJK ideographs, Arabic,
Devanagari, …) still draws `.notdef` unless the page supplies a face via
`@font-face`. This task owns the recorded follow-up choice.

## Goal

1. Measure and decide between a wider bundled subset and a system-font
   design; the ADR records the decision with the measurement. If system
   fonts are read, the renderer's sandbox read rules and their
   macOS/Linux/Windows applicators land here, deterministic and
   fail-closed when absent.
2. Whichever path is chosen, uncovered-script text on a page without
   `@font-face` draws real glyphs through it instead of `.notdef`
   boxes; a covering `@font-face` face still wins for its characters.
3. Extend `page_fonts` with a hermetic page in an uncovered script that
   proves the drawn glyphs (for a system-font path, a committed fixture
   font stands in deterministically on CI).

## Integration sketch

Window/agent sessions → renderer text layout and paint (`spiral-gyre`
text/fonts, `spiral-render` rasteriser). If system fonts are chosen, the
renderer's sandbox gains the font-read rule through `spiral-sandbox` on
all three platforms; no new `unsafe` and no new allowlist. Boundary
crossed only then: renderer → OS font files under its existing sandbox.

## Reachability

`main.rs` (`--window` and agent sessions) → renderer text layout/paint →
fallback face selection → `SoftwareRenderer`. A page still cannot name a
local file: `local()` remains refused; fallback is engine-chosen.

## Result

_Not started._