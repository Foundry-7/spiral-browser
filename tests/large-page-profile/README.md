# large-page-profile — large-page renderer profiling harness

Dev-only profiling harness (task M3-86), run via its manifest
path like `layout-wpt`:

```
cargo run --release --manifest-path tests/large-page-profile/Cargo.toml
```

It deterministically generates a page at Wikipedia-article
scale (thousands of DOM nodes under several thousand author
CSS rules, including a floated infobox table, a flex toolbar
and nested lists), then drives it through the renderer load
path's phase calls — HTML parse, `<style>` collection and CSS
parse, Gyre layout, paint, and tiled software raster of one
1024×768 viewport — timing each phase separately. Layout,
paint and raster repeat (`--reps N`, default 3) and the best
run is reported. No network is involved; the fixture is
generated in-process so every run measures the same page.

The harness exits non-zero when the fixture fails an
integrity check (article-scale node counts, a page taller
than the viewport, paint ops and visible ink) or when the
best total pipeline time exceeds its generous 30-second
budget — the guard against the multi-minute no-first-frame
regression found live on 2026-12-26 and recorded in
`docs/research/2026-12-renderer-profile.md`, which holds the
measured before/after numbers for this harness.
