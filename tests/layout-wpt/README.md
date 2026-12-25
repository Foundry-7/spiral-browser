# layout-wpt — Gyre layout reftest harness

Dev-only harness (task M3-06), run via its manifest path like
`parser-wpt`:

```
cargo run --release --manifest-path tests/layout-wpt/Cargo.toml
```

Each case under `cases/<name>/` is a reftest pair: `test.html`
exercises one layout feature; `ref.html` reaches the same
visual result by plainer means. A case passes when both
documents rasterise to identical pixels through
`spiral_browser::slice::render_dom_frame_with_stylesheet`
(parse → layout → paint → software raster — the `slice.rs`
pipeline), with the document's `<style>` blocks collected
into the author stylesheet the way the renderer collects
them (M3-50). This measures Gyre/paint/raster directly,
**not** the windowed binary path; `tests/real-site-corpus`
covers that path. The harness viewport is the shell default
(1024×768), which `@media` cases evaluate against.

Results are baseline-gated in `baseline.tsv`
(`case<TAB>passed<TAB>total`): the harness exits non-zero
when a case drops below its baseline row or the case set
changes. `--verbose` prints mismatch pixel counts and
bounding boxes. Regenerate the baseline only when recording
a new measured baseline, with the change described in the
task Result:

```
cargo run --release --manifest-path tests/layout-wpt/Cargo.toml -- --write-baseline
```

Adding a case: create `cases/<name>/{test.html,ref.html}`
with `margin:0` on `body` in both, keep every dimension in
whole pixels, and make the reference reach the geometry by a
different mechanism (margins, inline-block, absolute
positioning) rather than copying the test markup. A case
that exposes a genuine Gyre bug stays in the corpus with a
baseline row of `0` until the bug is fixed.
