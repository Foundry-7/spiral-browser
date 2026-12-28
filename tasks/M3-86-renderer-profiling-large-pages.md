---
id: M3-86
title: Profile the renderer on large real-world pages and fix the top hotspots
status: done
branch: task/M3-86
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on:
  - M3-13
owns:
  - crates/spiral-gyre/
  - crates/spiral-paint/
  - crates/spiral-render/
  - tests/large-page-profile/
  - docs/research/
  - tasks/M3-86-renderer-profiling-large-pages.md
  - CHANGELOG.md
accept:
  - "cargo run --release --manifest-path tests/large-page-profile/Cargo.toml"
  - "cargo run --release --manifest-path tests/layout-wpt/Cargo.toml"
  - "just check"
---

# M3-86 — Profile the renderer on large real-world pages

Found live 2026-12-26: loading the desktop Wikipedia
article for Akira (film) in the release shell never
presents a frame. The renderer fetched and parsed the
page and its subresources, then sat at 100% CPU for over
2½ minutes (2:38 CPU time observed) with no first frame;
the window's 30-second navigation wait fired long before.
Mobile Wikipedia timed out identically. The fixture corpus
and authored reftests are all small pages, so nothing in
the gate suite exercises this scale.

Prime suspects from the existing backlog, to confirm or
clear with measurement (not intuition):

- Per-element recursive `ResolvedStyle::resolve` walking
  the ancestor chain (O(N·depth) per query; the same
  recursion behind finding #183's non-blocker and the
  M3-52 Windows stack overflow). M3-78 already tickets
  iterative style resolution — if M3-78 lands first, this
  task profiles what remains; the two tasks share
  `spiral-gyre/` and must not run concurrently.
- Cascade selector matching over MediaWiki's large
  author sheets.
- Layout passes over a multi-thousand-node DOM, and
  harfrust shaping volume in paint preparation.

## Goal

1. Reproduce the slow load hermetically (snapshot corpus
   or loopback fixture at Wikipedia-article scale; no
   dependence on live wikipedia.org in the gate).
2. Profile it (sampling profiler or instrumented timings
   per phase: parse, style, layout, paint, raster) and
   publish `docs/research/2026-12-renderer-profile.md`
   with the method, per-phase numbers, and a ranked
   hotspot list. No performance claim without a number
   measured in this task (AGENTS.md §6).
3. Fix the top bounded hotspots inside `owns:` and record
   before/after timings for the same fixture. Anything
   larger becomes a follow-up task naming the hotspot.

## Reachability

Renderer load path: `spiral-renderer` →
`spiral_browser::slice::render_dom_frame_view` →
`LayoutEngine::layout_with_image_sizes` (Gyre layout;
the per-pass `StyleCache` lives in its `LayoutCtx` and
serves every internal style query) →
`PaintEngine::paint_with_images_and_forms` (one
`StyleCache` per pass) → `TileCache` raster. The profile
harness drives the same phase calls directly
(`LayoutEngine::layout`, `PaintEngine::paint`,
`TileCache::render`) and reports the split; `layout-wpt`
staying 32/32 proves the fixes did not change rendering
outcomes.

## Result

M3-78 has not landed (still `todo`), so this task owns
the style-resolution hotspot M3-78 lists as a backlog
item; the iterative fold here covers style resolution
only — layout recursion remains M3-78's.

**Harness.** New standalone crate
`tests/large-page-profile/` (plus README): a
deterministic generated page at Wikipedia-article scale
(218,414-byte HTML; 5,111 DOM nodes, 2,329 elements;
1,718 parsed author rules over 90 sections, nav, flex
toolbar, floated infobox table, nested lists), timed by
phase (parse HTML, collect+parse CSS, layout, paint,
tiled raster at 1024×768) with integrity checks and a
30 s total budget. `--reps N` repeats layout/paint/
raster, best run reported. No network.

**Profile.** `docs/research/2026-12-renderer-profile.md`
holds the method, per-phase numbers and the ranked
hotspot list (macOS `sample(1)`, 2 ms sampling,
release+debuginfo build). Headline: parse, CSS parse
and raster are noise (≤4 ms each); layout was 95% of
the pipeline, dominated by per-ancestor style
recomputation — `compute_style` recursing the ancestor
chain per query, each ancestor re-matching every rule —
amplified by `text_metrics_for` resolving the chain
three times per text node, plus per-check allocations
in selector matching and the shaped-width cache key.
Harfrust shaping did not rank.

**Fixes (all inside `owns:`).**

- `spiral-gyre::style::StyleCache`: memoised computed
  styles per pass, ancestor chains folded iteratively
  (no per-level stack growth). `LayoutCtx` carries an
  owned-sheet variant so formatters borrow the context
  immutably; paint builds one borrowed cache per pass.
  `ResolvedStyle::resolve` keeps its signature/semantics
  via a throwaway cache. Two colocated tests: cache
  equals uncached resolution (inheritance + `var()`),
  and a 20,000-deep chain resolves iteratively.
- Cache-aware internal measurement in `measure.rs`
  (`text_metrics_for_with_cache`, `white_space_mode_for`,
  `control_content_size`, `is_inline_level_with_cache`,
  intrinsic width walk); public wrappers unchanged.
  `LayoutCtx::style` helper; flex/grid/inline/block
  resolve sites go through the pass cache.
- Allocation-free hot matching: `eq_ignore_ascii_case`
  tag tests, scan-without-collect class tests, borrowed
  sibling tag, stack-buffer pseudo-class dispatch,
  allocation-free `wide_keyword`.
- `fonts::shaped_width_em`: face-first cache keying so
  hits borrow the text (no `String` allocation per
  lookup); per-face cap 16,384.

**Exact commands run and outcomes** (development Mac,
arm64, macOS 27.0.0, 2026-12-29; release+debuginfo):

- `cargo run --release --manifest-path tests/large-page-profile/Cargo.toml -- --reps 1`
  (before fixes): parse-html 3.9 ms, parse-css 3.5 ms,
  layout 18,138.1 ms, paint 845.5 ms, raster 3.6 ms,
  total 18,994.7 ms; page height 29,954, ops 3,261,
  ink 268,605. Reproduces the no-first-frame class.
- Sampling over `--reps 4` (20 s, 7,330 worker samples):
  layout 6,982; `collect_rules` 1,340 in-stack,
  `compute_style` 1,170 + 849, `to_lowercase` 693,
  malloc/free top-of-stack 1,337 + 1,164.
- Same harness `--reps 1` (after fixes): layout
  130.6 ms (~139×), paint 47.1 ms (~18×), total
  188.6 ms (~100×); page height/ops/ink identical.
- Sampling over `--reps 300` (15 s, 5,578 samples;
  best-of-300 total 149.7 ms): remaining stacks are
  `String`/`ComputedStyle` clone churn and per-text-node
  chain walks; `collect_rules` down to ~85 in-stack.
- `cargo run --release --manifest-path tests/large-page-profile/Cargo.toml`
  (accept, final tree): layout 99.4 ms, paint 48.7 ms,
  total 154.1 ms — within the 30 s budget.
- `cargo run --release --manifest-path tests/layout-wpt/Cargo.toml`
  (accept): TOTAL 32/32, unchanged.
- `cargo test -p spiral-gyre --lib style_cache`: 2 passed
  (new colocated tests).
- `just check`: ALL GREEN (fmt, clippy `-D warnings`,
  workspace tests, build, orphan-exports audit — gyre
  59 symbols all wired, incl. the new `StyleCache` via
  paint — and doc-drift audit, 0 findings).

**Leftovers.** (1) Clone churn on cache hits,
`:not()`/`:is()` selector-list re-parsing per match,
and rightmost-compound rule indexing (only if a larger
sheet re-ranks it) — owned by `tasks/M3-105-renderer-profile-remainder.md`,
created in this PR with the after-fix sample ranking.
(2) Re-profile on a captured/live Wikipedia snapshot —
owned by M3-99's live corpus variant; the fixture here
is synthetic at article scale. (3) Iterative layout
recursion (style resolution only was made iterative
here) — remains M3-78's backlog item. No leftover is
shipped as data or a stub; direct
`ResolvedStyle::resolve` callers outside layout/paint
(browser find/hit-testing) keep the uncached one-off
path by design, now iterative but still per-call.
