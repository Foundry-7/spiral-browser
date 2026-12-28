# Renderer profile — large-page first frame (M3-86)

On 2026-12-26 the release shell loaded the desktop
Wikipedia article for Akira (film) and never presented a
frame: the renderer had fetched and parsed the page and
its subresources, then sat at 100% CPU for over
2½ minutes (2:38 CPU time observed). This document
reproduces that load hermetically, profiles it by phase,
ranks the hotspots from a sampling profile, and records
the before/after numbers for the fixes that landed in
M3-86. Every number below was measured in this task;
no claim here rests on a harness that did not run.

## Fixture (hermetic, deterministic)

`tests/large-page-profile/` generates its page
in-process (fixed-seed PRNG, no network, byte-identical
every run):

- 218,414 bytes of HTML; 5,111 DOM nodes (2,329 elements,
  2,781 text nodes).
- 90 article sections (heading, three paragraphs with
  links and emphasis, nested blocks), a 24-item navigation
  list, a flex toolbar, a floated infobox table (14 rows),
  a nested table-of-contents list, blockquotes and fact
  lists.
- Author CSS generated to MediaWiki shape: 1,837 rules
  emitted (1,718 top-level parsed rules), spanning single
  classes (700), descendant selectors (400), tag-plus-class
  (300), article-scoped descendant chains (200), attribute
  selectors, `:nth-child`, `:not()`/`:is()`, an `@media`
  wide-screen block, an `@media print` block and one
  `@layer`. Most rules match nothing on most nodes, as in
  a real article stylesheet.

The harness (`cargo run --release --manifest-path
tests/large-page-profile/Cargo.toml`, `--reps N` to
repeat) times the same phase calls the renderer load
path uses in `slice.rs`: `spiral_fmt::parse_html`,
`<style>` collection plus `parse_css`,
`LayoutEngine::layout`, `PaintEngine::paint`, and tiled
raster (`TileCache`, 256px tiles) of one 1024×768
viewport — the shell default. It exits non-zero on
integrity failures or a best-run total over its 30 s
budget.

## Method

Phase timings are wall-clock `Instant` measurements in
the harness, release build with debug info. The
within-layout ranking comes from macOS `sample(1)`
(every 2 ms for 20 s, 7,330 worker-thread samples) over
a `--reps 4` harness run on the unmodified code, then a
second sample (5,578 worker samples over 15 s) over a
`--reps 300` run of the fixed build. Machine: the
development Mac (arm64, macOS 27.0.0), 2026-12-29.
One machine, one fixture: absolute numbers will move
elsewhere; the phase split and the ranking are the
portable findings.

## Per-phase numbers (same fixture, `--reps 1`)

| Phase | Before (ms) | After (ms) | Change |
|---|---|---|---|
| parse HTML | 3.9 | 4.0 | — |
| parse CSS | 3.5 | 3.6 | — |
| layout | 18,138.1 | 130.6 | ~139× faster |
| paint | 845.5 | 47.1 | ~18× faster |
| raster | 3.6 | 3.2 | — |
| **total** | **18,994.7** | **188.6** | **~100× faster** |

The after-fix default run (`--reps 3`, best of) measured
160.1 ms total (layout 105.9 ms, paint 47.8 ms); a
best-of-300 steady-state run measured 149.7 ms (layout
94.7 ms, paint 46.0 ms). Rendering outcomes are
unchanged: page height (29,954 px), display-list op
count (3,261) and inked pixels (268,605) are identical
before and after, and `tests/layout-wpt` passes 32/32
after the fixes.

## Ranked hotspots (before, from the sample)

1. **Per-ancestor style recomputation dominated
   everything.** 6,982 of 7,330 worker samples were in
   layout, and the stacks run through
   `style::collect_rules` (1,340 in-stack),
   `style::compute_style` (1,170 + 849 at its two hot
   offsets) and `style::matches_selector_steps`
   (~500 + 450 + 449 + 437 across offsets), with
   malloc/free as the top-of-stack leaf (1,337 + 1,164).
   `ResolvedStyle::resolve` recomputed every ancestor,
   and each ancestor re-matched every rule in every
   sheet. Layout asks for styles many times per element,
   and `measure::text_metrics_for` made it worse: it
   resolved the full ancestor chain three times per
   text node (font-size loop, line-height loop, font
   lookup), each resolve recursively re-resolving the
   chain — quadratic in depth before the rule scan even
   starts. At this fixture's scale that is the
   multi-minute no-frame load.
2. **Selector matching allocated per check.**
   `matches_compound` lower-cased both tag strings on
   every type-selector test (`to_lowercase`, 693
   in-stack samples), collected the class attribute into
   a fresh `Vec` per compound, and structural
   pseudo-classes lower-cased the pseudo name and built
   sibling vectors (with a lower-cased tag) per
   evaluation. All multiplied by hotspot 1.
3. **Shaped-width cache allocated its lookup key.**
   `fonts::shaped_width_em` built a fresh `(usize,
   String)` key — a `String` allocation — on every call,
   hit or miss. Not separately visible in the sample
   (dwarfed by hotspot 1), found by inspection and fixed
   with the same change set.
4. **Cleared by measurement:** HTML parse (3.9 ms),
   CSS parse (3.5 ms) and tiled raster (3.6 ms) are
   noise at this scale. Harfrust shaping does not appear
   in the before sample's top stacks; word widths are
   cached.

## Fixes landed (M3-86)

Bounded to `spiral-gyre` and `spiral-paint`:

- **`StyleCache`** (`spiral-gyre::style`, re-exported):
  memoised computed styles for one pass over an
  immutable DOM. `LayoutCtx` carries an owned-sheet
  variant (`OwnedStyleCache`, interior-mutable so
  formatters borrow the context immutably); paint
  constructs one borrowed cache per pass. Ancestor
  chains fold iteratively root-first, which also removes
  the recursion behind M3-52's deep-DOM stack overflow
  for style resolution (layout recursion itself remains,
  tracked in M3-78). One-off `ResolvedStyle::resolve`
  keeps its signature and semantics, resolving through
  a throwaway cache.
- **Cache-aware measurement**: `text_metrics_for`,
  `white_space_mode_for`, `control_content_size`,
  `is_inline_level` and the intrinsic-width walk gained
  `*_with_cache` internal variants resolving through the
  pass cache; the public wrappers keep their signatures.
- **Allocation-free selector matching**: tag tests use
  `eq_ignore_ascii_case`; class tests scan
  `split_whitespace` without collecting; sibling lookup
  borrows the tag instead of lower-casing a copy;
  pseudo-class dispatch lower-cases into a stack buffer;
  `wide_keyword` compares case-insensitively without
  allocating.
- **Shaped-width cache**: keyed by face first so hits
  borrow the text; the per-face cap rose from a global
  8,192-entry clear-all to 16,384 entries per face.

## What remains (ranked from the after-fix sample)

The 5,578-sample after-fix profile is flat: the top
stacks are `String` clone (416 + 144 in-stack),
malloc/free leaves, `ComputedStyle` clone (~180 across
offsets) and `text_metrics_for_with_cache` chain walks
(~110), with `collect_rules` down to ~85. Nothing
dominates the way hotspot 1 did. The remainder is owned
by M3-105 (clone-light cache access, `:not()`/`:is()`
argument memoisation, and rightmost-compound rule
indexing if a larger sheet re-ranks it), with a
re-profile on the live-fetched corpus variant when
M3-99 lands. The synthetic fixture is at article scale
but is not a captured Wikipedia snapshot; the phase
split (layout ≫ paint ≫ raster ≈ parse) is the claim,
not the third significant figure.
