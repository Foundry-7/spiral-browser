---
id: M2-12
title: Text and i18n — encoding, bidi/linebreak, shaping
status: claimed
branch: task/M2-12
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on:
  - M1-03
owns:
  - Cargo.toml
  - Cargo.lock
  - deny.toml
  - crates/spiral-fmt/
  - crates/spiral-gyre/
  - crates/spiral-vortex/src/builtins/
  - crates/spiral-render/src/font.rs
accept:
  - "cargo test -p spiral-fmt -p spiral-gyre -p spiral-vortex"
  - "cargo deny check"
  - "just check"
---

# M2-12 — Text and i18n — encoding, bidi/linebreak, shaping

Dec-2026 pins per audit section 6: encoding_rs (BOM/meta/Content-Type detection, parse_html byte entry), TextEncoder/TextDecoder, navigator.language(s) + html lang/xml:lang reflection, ICU4X 2.4 normalizer/segmenter (UAX#14/#15) and properties, unicode-bidi 0.3.18 ONLY after verifying its embedded Unicode version, harfrust (HarfBuzz-15 parity; pin the then-current 0.x) + skrifa shaping behind a Gyre text module with script-aware font fallback. rustybuzz is archived upstream — do not adopt. East Asian Width via ICU4X properties.
