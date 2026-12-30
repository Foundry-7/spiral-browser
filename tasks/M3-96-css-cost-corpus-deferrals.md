---
id: M3-96
title: CSS cost — lift corpus deferrals, re-record gnu.org
status: done
branch: task/M3-96
agent: opencode/openrouter/~deepseek/deepseek-flash-latest
depends_on:
  - M3-46
owns:
  - crates/spiral-fmt/
  - crates/spiral-gyre/
  - tests/real-site-corpus/
  - docs/research/
  - tasks/M3-96-css-cost-corpus-deferrals.md
  - CHANGELOG.md
accept:
  - "cargo run --release --manifest-path tests/real-site-corpus/Cargo.toml"
  - "just check"
---

# M3-96 — CSS cost: lift corpus deferrals, re-record gnu.org

Filed verbatim from `docs/research/2026-12-measurement-depth-2.md`.

Profile why python's ~514KB linked sheets and wikipedia's
~60KB inline sheet exceed the 30s renderer navigation
budget (bisect evidence in the research doc); fix the CSS
parse/cascade cost, lift `deferred-css.tsv` rows, re-record
gnu.org assets when reachable, regenerate
`references.tsv`. Gate M3's styles row closes here and at
M3-69.

## Reachability

The call path from the `spiral-browser`/`spiral-renderer`
binary is unchanged and now actually styles these pages:
`spiral-renderer` `page_stylesheet` / `drain_sheet_frames`
(`crates/spiral-browser/src/bin/spiral-renderer.rs`) parses
the recorded/linked sheets with `spiral_fmt::parse_css` into
one `Stylesheet`; `render_frame_view` → `LayoutEngine::layout`
→ `spiral_gyre::style::OwnedStyleCache` and the paint/find
`ResolvedStyle::resolve` calls run the cascade in
`crates/spiral-gyre/src/style.rs`, where the cost fix lives
(shared `Rc` custom-property maps, map-reusing `computed_map`,
moving values in `prepare_regular_pool`, allocation-free
`is_shorthand`). `tests/real-site-corpus` run with the
deferral rows lifted serves python's four linked sheets and
wikipedia's inline sheet and passes 8/8 with those recorded
CSS applied (unique colours 2263 and 2298, not the deferred
642 and 1671). Before/after timings are below and in
`docs/research/2026-12-css-cost-m3-96.md`.

## Result

Profiled with a throwaway release example (deleted before
hand-in) driving the same parse and style paths the renderer
uses. Parse is cheap: 3.5 ms for wikipedia's 59,551 bytes /
323 rules and ~6.1 ms for python's 513,924 bytes across four
linked sheets (1,840 parsed rules). Author-rule selector
matching is also cheap: 8.7 ms for 414,180 alternatives
across wikipedia's 1,180 elements. The cost was the cascade's
custom-property handling: every element cloned the inherited
custom map three times even when it declared no custom
property (wikipedia has 243 `var()` uses), and
`prepare_regular_pool` cloned every non-`var()` value then
called an allocating shorthand helper.

Fix (`crates/spiral-gyre/src/style.rs`): computed
custom-property maps are `Rc<HashMap<…>>` shared by reference
with children that declare no custom properties and copied
only when a node redeclares one; `computed_map` reuses the
private inherited copy instead of building a second map;
`prepare_regular_pool` moves owned values when no `var()`
substitution applies; `is_shorthand` replaces the allocating
`shorthand_longhands` membership check. New regression tests
cover shared maps not leaking to siblings and `initial`
removing an inherited custom property. Drawn frames hash
identically before and after the optimisation.

Engine timings (release, same machine):
- wikipedia shared `StyleCache` resolve all: 223.5 ms → 29.2 ms
- wikipedia fresh `ResolvedStyle::resolve` per element: 2011.5 ms → 491.8 ms
- python shared resolve all: 50.3 ms → 44.2 ms
- python fresh resolve per element: 515.4 ms → 453.1 ms

Corpus changes: `deferred-css.tsv` rows lifted (no active
rows; header/format kept); `references.tsv` regenerated for
all eight entries (pre-existing references all differed on
drawn pixels after intervening font work while title/marker
still passed 8/8); `README.md` updated; profiling written to
`docs/research/2026-12-css-cost-m3-96.md`; `CHANGELOG.md`
entry added. Both formerly deferred sites now complete well
inside the 30 s budget (single sequential runs during this
task: python ~2–5 s, wikipedia ~5–8 s with variable machine
load; before the fix on the same tree, CSS-served runs
measured 1.76 s and 9.70 s under lighter load, so the
original 30 s bisect predates the intervening style cache).
`gnu.org` re-record attempted on 2026-12-30:
`curl -sS -I --max-time 15 https://www.gnu.org/`,
`curl -4 -sS -I --max-time 20 https://www.gnu.org/`,
`curl -sS -I --max-time 20 http://www.gnu.org/` and a fetch
request all timed out (`https://example.com/` answered 200),
so gnu stays recorded as missing and its reference pins the
unstyled page; gnu reachability re-probing stays in M3-99's
existing live-variant scope. No other leftover.

Commands run and outcomes:
- `bash scripts/doctor.sh` → `doctor: healthy`.
- `cargo build --release -p spiral-browser --bin spiral-renderer` → success.
- `cargo run --release --manifest-path tests/real-site-corpus/Cargo.toml -- --verbose` (before changes, deferred rows still in place) → title/marker 8/8 but drawn frames 0/8 against the 2026-12-27 references (intervening font work), gated run would fail; recorded as the reason to regenerate.
- `/usr/bin/time -p tests/real-site-corpus/target/release/real-site-corpus --only python --verbose` (deferral row lifted, pre-fix) → presented with CSS, 1.76 s.
- `/usr/bin/time -p tests/real-site-corpus/target/release/real-site-corpus --only wikipedia --verbose` (deferral row lifted, pre-fix) → presented with CSS, 9.70 s.
- `cargo test -p spiral-gyre` → 102 unit + 38 layout_completeness + 6 layout_tests + 1 edge_sizes + 1 layout_engine_surface passed, 0 failed.
- `cargo run --release --manifest-path tests/real-site-corpus/Cargo.toml -- --write-references --verbose` → TOTAL 8/8, wrote `references.tsv`.
- `cargo run --release --manifest-path tests/real-site-corpus/Cargo.toml` → TOTAL 8/8 (accept).
- `just check` → first run failed fmt (one wrapped test line) and then doc-drift (`gates/M3.md` styles row still Pending); fixed both (`cargo fmt --all`, gate row moved to Met naming M3-96), then `=== just check: ALL GREEN ===` (fmt, clippy, workspace tests, build, orphan-exports and doc-drift all pass).
