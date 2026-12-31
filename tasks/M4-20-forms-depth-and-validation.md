---
id: M4-20
title: Forms depth and validation
status: todo
branch:
agent:
depends_on:
  - M3-55
  - M3-70
owns:
  - crates/spiral-dom/
  - crates/spiral-gyre/
  - crates/spiral-paint/
  - crates/spiral-render/
  - crates/spiral-vortex/
  - crates/spiral-browser/src/bin/spiral-renderer.rs
  - crates/spiral-browser/tests/page_forms.rs
  - tasks/M4-20-forms-depth-and-validation.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test page_forms"
  - "just check"
---

# M4-20 — Forms depth and validation

## Goal

1. Complete HTML form controls beyond text/password: email/url/tel/search/number/range/color/date/time/month/week/datetime-local/file/checkbox/radio/hidden, `<select>`/`<optgroup>`/`<datalist>` (including customizable-select basics), `<textarea>`, labels and `for`, `fieldset`/`legend` disabled state.
2. Constraint Validation API and CSS states (`checkValidity`, `reportValidity`, `setCustomValidity`, `validity`, `:valid`/`:invalid`/`:user-valid`/`:user-invalid`/`:required`/`:optional`/`:in-range`/`:out-of-range`/`:placeholder-shown`/`:default`/`:checked`/`:indeterminate`/`:disabled`/`:enabled`) with spec-accurate `input`/`change`/`invalid` events.
3. `FormData` (including file entries), form submission encoding (urlencoded/multipart/text), `formnovalidate`, `novalidate`, `inputmode`/`enterkeyhint`/`autocomplete` hooks, and basic native picker/popup drawing for select/date/color/range/file; reuse M3-70's IME/selection wiring.
4. Prove typed input, validation states, submission payloads and native control rendering through `page_forms.rs`; unsupported picker types are named gaps with a follow-up task rather than dead controls.

## Reachability

Renderer DOM form state → Vortex element/DOM bindings → Gyre layout/paint for controls and validation → browser form-submission plan (M3-55) → loopback server assertion. Prove with `page_forms` loopback cases.

## Result

_Not started._
