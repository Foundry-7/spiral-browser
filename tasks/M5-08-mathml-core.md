---
id: M5-08
title: MathML Core layout and math fonts
status: todo
branch:
agent:
depends_on:
  - M3-58
  - M4-10
  - M4-11
owns:
  - crates/spiral-gyre/
  - crates/spiral-paint/
  - crates/spiral-render/
  - crates/spiral-browser/tests/page_mathml.rs
  - tests/layout-wpt/
  - tasks/M5-08-mathml-core.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test page_mathml"
  - "cargo run --release --manifest-path tests/layout-wpt/Cargo.toml"
  - "just check"
---

# M5-08 — MathML Core and math fonts

## Goal

1. Lay out and paint the MathML Core subset now Baseline: `<math>`,
   `<mrow>`, `<mi>`, `<mn>`, `<mo>`, `<ms>`, `<mtext>`, `<mfrac>`, `<msqrt>`,
   `<mroot>`, `<msub>`, `<msup>`, `<msubsup>`, `<munder>`, `<mover>`,
   `<munderover>`, `<mtable>` and spacing/operator dictionary basics, with
   MathML attributes and CSS interaction where Core requires it.
2. Read OpenType MATH table constants, variants and assembly from Gyre's
   font stack (M4-10/M4-11) and implement `font-family: math` / math script
   fallback, so fractions, radicals and scripts stretch and align like the
   committed math font dictates rather than using ad-hoc boxes.
3. Malformed MathML and hostile nesting stay bounded (iterative layout,
   element/depth caps) and render fallback text where Core says so;
   MathML-in-SVG or MathML beyond Core is recorded as a named gap if not
   delivered.
4. Prove a committed licensed math font renders a reference equation through
   `page_mathml.rs` and a layout-wpt reftest.

## Reachability

`main.rs --window` → renderer DOM (MathML namespace from M3-58) → Gyre
MathML layout + MATH-table font metrics → paint → `SoftwareRenderer` → Frame.
Prove with `page_mathml` and layout-wpt.

## Result

_Not started._
