---
id: M2-12
title: Text and i18n — encoding, bidi/linebreak, shaping
status: done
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

## Result

Text and i18n landed inside `owns:` only (root
`Cargo.toml`/`Cargo.lock`, `crates/spiral-fmt/`,
`crates/spiral-gyre/`, `crates/spiral-vortex/src/builtins/`,
`crates/spiral-render/src/font.rs`; `deny.toml` needed no
change — all new deps pass the existing policy).

### What changed

- **Encoding detection (`crates/spiral-fmt/src/encoding.rs`,
  new)**: WHATWG order — BOM via `encoding_rs`, then a
  spec-faithful `<meta>` prescan of the first 1024 bytes
  (comments skipped; `charset` and
  `http-equiv="Content-Type"` forms; UTF-16 meta → UTF-8;
  unknown/replacement labels keep scanning), then the
  transport encoding (response `Content-Type` charset), then
  UTF-8. New public entry points `parse_html_bytes` and
  `parse_html_fragment_bytes` at the crate root alongside the
  existing `&str` parsers; `decode_html_bytes` /
  `prescan_encoding` / `DetectedEncoding` are the reusable
  surface. 12 colocated tests (BOM precedence, meta charset,
  http-equiv extraction, commented-out meta, UTF-16→UTF-8,
  bogus-label continuation, transport fallback, replacement
  behaviour, end-to-end document + fragment parses).
- **Gyre text module (`crates/spiral-gyre/src/text.rs`, new)**:
  - `normalize_nfc` / `is_nfc` — ICU4X 2.4 composed normaliser
    (UAX #15).
  - `break_segments` — ICU4X line segmenter (UAX #14, strict
    line breaking). Wired into `measure::collapsed_words`,
    replacing the whitespace split, so CJK text breaks between
    ideographs; existing inline/intrinsic tests unchanged and
    green.
  - `east_asian_width_units` / `display_columns` — ICU4X
    properties (UAX #11): wide/fullwidth = 2 columns, else 1
    (ambiguous = 1, non-East-Asian-context assumption,
    documented). Wired into `measure::word_width`.
  - `bidi_levels` / `paragraph_direction` — UAX #9 via
    unicode-bidi 0.3.18. **Version verification (per task
    text): embedded Unicode is 16.0.0**
    (`char_data/tables.rs:8` in the pinned crate), while ICU4X
    2.4 carries Unicode 18 — the skew is recorded in the
    module docs, not hidden. Levels are exposed per character
    (unicode-bidi reports per byte; collapsed here); layout
    keeps logical order, as CSS requires for line breaking.
  - `shape` — harfrust 0.16 shaping over skrifa 0.42 fonts
    with script-aware fallback: text splits into runs by
    first-covering-font (skrifa charmap), uncovered runs shape
    with the first font (`.notdef`), unparseable fonts yield
    no glyphs — never an error, never a panic. The scale
    parameter is `scale_font_units: i32` (font units, not
    pixels — renamed in the review fix round below). Tested
    with a hand-built minimal TrueType fixture (cmap coverage,
    mixed runs, empty/invalid inputs).
- **Vortex builtins (`crates/spiral-vortex/src/builtins/`)**:
  - `encoding.rs` (new): `TextEncoder.encode()` → plain Array
    of byte values (no ArrayBuffer surface exists yet,
    documented); `TextDecoder.decode(input, options)` with
    UTF-8 and windows-1252 (incl. the iso-8859-1 alias) —
    other known labels raise a named-gap `TypeError` rather
    than mis-decoding silently; UTF-16 labels raise the
    named-gap `TypeError` too (an earlier version of this
    task decoded them as UTF-8, which was wrong — see the
    review fix round below); `fatal: true` rejects invalid
    sequences.
    Registration into `install_globals` is one line for the
    task owning `vm/interpreter.rs` (outside this task's
    `owns:`); the module is exercised end-to-end through the
    interpreter in its colocated tests (3 tests).
  - `navigator.rs` (new): `create_navigator_object` snapshot
    builder — `language` + frozen `languages` array; default
    preference `["en-AU"]` (no user-locale source exists yet;
    documented, overridable. 2 tests.
  - `dom.rs`: element builder now reflects `lang` (reflected
    string) and `dir` (enumerated, invalid-value default
    `"ltr"`) reading the content attributes directly — true
    IDL reflection methods on `Dom` belong to a `spiral-dom`
    task (outside `owns:`). 1 new test + updated reflection
    assertions.
- **Render (`crates/spiral-render/src/font.rs`)**:
  `glyph_for_char` total-function fallback (ASCII glyph or
  space glyph; wide/CJK advance is Gyre's measurement concern,
  documented in the module docs). The `software.rs` call-site
  swap is outside this task's `owns:` (only `font.rs` is) —
  recorded below.
- **Manifests**: root `Cargo.toml` gains the Dec-2026 pins —
  `encoding_rs 0.8`, ICU4X 2.4 trio (`default-features =
  false`, `compiled_data` only — no segmenter `auto`/LSTM
  feature, `new_for_non_complex_scripts` used instead),
  `unicode-bidi 0.3`, `harfrust 0.16` (superseding the staged
  0.8), `skrifa 0.42` (current stable; the audit's 0.50 is not
  yet the latest stable published — 0.42.1 is). `swash` /
  `cosmic-text` staged entries untouched. `Cargo.lock`
  refreshed.

### Commands run (exact) and outcomes

- `bash scripts/doctor.sh` — healthy (all checks `ok`).
- `cargo test -p spiral-fmt -p spiral-gyre -p spiral-vortex`
  — **all passed**: spiral-fmt 220 tests (127 lib incl. 12 new
  encoding tests + 93 integration), spiral-gyre 105 (59 lib
  incl. 7 new text tests + 46 integration), spiral-vortex 171
  lib (incl. 6 new: 3 encoding, 2 navigator, 1 lang/dir) + 38
  surface. One initial failure fixed before hand-in (test
  fixture byte literal); the hand-built test font needed
  three layout corrections during development (table-length
  vs subtable-length, missing alignment padding, hhea
  field widths, cmap header width) — all in the fixture only,
  production shaping code unchanged by those fixes.
- `cargo deny check` — **passed**: `advisories ok, bans ok,
  licenses ok, sources ok` (duplicate-entry warnings for
  pre-existing crates unchanged).
- `just check` — **ALL GREEN** (fmt, clippy `-D warnings`
  workspace-wide, full workspace tests, build,
  orphan-exports + tool-coverage + doc-drift audits). Two
  gate iterations needed fixes: a `question_mark` clippy
  finding in the prescan and dead-code errors on the staged
  vortex encoding module (resolved with the codebase's
  existing `#[allow(dead_code)]` staged-surface pattern,
  documented in-module), plus one orphan-export wiring fix
  (`parse_html_fragment_bytes` now consumed by a colocated
  test).

### Decisions

- **owns-boundary wiring**: `owns:` covers
  `crates/spiral-vortex/src/builtins/` but not
  `vm/interpreter.rs` or `spiral-dom`, and render only
  `font.rs`. Following the M2-04 precedent, this task ships
  tested builders + snapshot objects; the one-line
  `install_globals` registration, `Dom` lang/dir reflection
  methods, and the `software.rs` glyph call-site swap are
  recorded as leftovers for the tasks owning those paths.
  No drive-by edits outside `owns:` were made (verified with
  `git status` — every changed path is in `owns:` or is this
  task file).
- **Bidi Unicode skew**: unicode-bidi 0.3.18 verified at
  Unicode 16.0.0 vs ICU4X 2.4's Unicode 18. Adopted anyway
  per the task text (0.3.18 is the current release); the skew
  is documented at the module head and in `bidi_levels`.
- **Segmenter without complex scripts**: the ICU4X segmenter
  is built via `new_for_non_complex_scripts` (no LSTM feature),
  so Khmer/Lao/Myanmar/Thai dictionary breaking is not
  covered — recorded, not silently approximated.
- **Navigator default `en-AU`**: no locale source exists;
  the project's AU-English convention makes `en-AU` the
  documented engine default.

### Left open

- One-line registration of `encoding::install` and the
  `navigator` global in `install_globals` (task owning
  `vm/interpreter.rs`); `TextEncoder`/`TextDecoder` then gain
  the `ArrayBuffer`/`Uint8Array` surface with M2-14.
- `Dom::reflected_lang` / `set_reflected_lang` / `dir`
  reflection methods in `spiral-dom` (task owning it);
  `xml:lang` attribute reflection likewise.
- `software.rs` glyph call-site swap to `glyph_for_char`
  (rendering task owning `software.rs`); shaped-glyph paint
  path consumption of `spiral_gyre::text::shape`.
- Full Encoding Standard label table via `encoding_rs` in
  Vortex (needs `spiral-vortex/Cargo.toml`, outside `owns:`).
- Complex-script (dictionary/LSTM) line breaking; bidi
  Unicode 18 data when unicode-bidi next releases.

### Review fix round (PR #64)

Cross-vendor review (REQUEST CHANGES) blocked on one item,
with four non-blocking suggestions. All addressed, inside
`owns:` only (`crates/spiral-vortex/src/builtins/`,
`crates/spiral-gyre/`, `crates/spiral-fmt/`, this file):

- **Blocking — `TextDecoder` UTF-16 silent mis-decode**
  (`crates/spiral-vortex/src/builtins/encoding.rs`): UTF-16
  labels (`utf-16`, `utf-16le`, `utf-16be`, `ucs-2`,
  `iso-10646-ucs-2`, `unicode`, `unicodefeff`,
  `unicodefffe`) previously mapped to the UTF-8 decoder, so
  `new TextDecoder('utf-16le').decode([65,0,66,0])` returned
  `"A\0B\0"`. They now take the named-gap `TypeError` path
  at construction (same as other unsupported known labels),
  and the module doc's incorrect standard claim is deleted.
  Regression test
  `decoder_rejects_utf16_labels_instead_of_misdecoding`
  pins the sampled labels plus the reviewer's probe bytes.
  The PR-body sentence claiming UTF-16-as-UTF-8 was the
  standard's rule is withdrawn.
- Suggestion (`encoding.rs`): unknown `TextDecoder` labels
  now raise `RangeError` (the Encoding Standard constructor
  behaviour for an unrecognised label) instead of
  `TypeError`; a `TextDecoderCommon.encoding` getter was
  added on the prototype (canonical label from the instance
  primitive value); the absent `fatal`/`ignoreBOM` getters
  and the decode-options placement of `fatal` are now
  documented as subset gaps rather than overstated wording.
- Suggestion (`crates/spiral-gyre/src/text.rs`): the
  `shape()` scale parameter is renamed
  `point_size: f32` → `scale_font_units: i32`, with
  font-units documentation on the parameter and on
  `ShapedGlyph.advance_x` (not pixels; the pixel conversion
  formula is given). Tests pass the tiny font's
  units-per-em (1000) and pin `advance_x == 500`.
- Suggestion (`crates/spiral-vortex/src/builtins/navigator.rs`):
  `navigator.languages` is now actually frozen
  (non-writable, non-configurable indices and `length`,
  non-extensible), with descriptor assertions in the
  colocated test, matching the "frozen array" doc wording.
- Suggestion (`crates/spiral-fmt/src/encoding.rs`):
  `decode_html_bytes` now documents the deliberate
  transport-vs-prescan UTF-16 distinction (a transport
  `charset=utf-16le` is honoured as UTF-16LE; the prescan
  remap to UTF-8 is unchanged), pinned by the new test
  `transport_utf16_decodes_as_utf16_unlike_prescan`.

Fix-round commands (exact) and outcomes:

- `bash scripts/doctor.sh` — healthy (all checks `ok`).
- `cargo test -p spiral-fmt -p spiral-gyre -p spiral-vortex`
  — **all passed**: spiral-fmt 129 lib tests (incl. 1 new
  transport-UTF-16 test) plus integration suites; spiral-gyre
  59 lib tests plus integration suites; spiral-vortex 172
  passed / 1 ignored (incl. 1 new UTF-16 regression test)
  plus 38 surface tests.
- `cargo deny check` — **passed**: `advisories ok, bans ok,
  licenses ok, sources ok` (duplicate-entry warnings are
  pre-existing and unchanged).
- `just check` — first run failed only `cargo fmt --check`
  on one long line in the new navigator test assertion
  (fixed; whitespace only). Re-run — **ALL GREEN**
  (`=== just check: ALL GREEN ===`: fmt, clippy
  `-D warnings`, full workspace tests, build, orphan-exports
  + tool-coverage + doc-drift audits).

