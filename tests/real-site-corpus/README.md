# real-site-corpus — named real-site corpus harness

Dev-only harness (task M3-06), run via its manifest path
like `parser-wpt`:

```
cargo build -p spiral-browser --bin spiral-renderer   # once, if the spawn below fails
cargo run --release --manifest-path tests/real-site-corpus/Cargo.toml
```

## What it measures

Each row of `corpus.tsv` names a real website. The harness
serves the recorded snapshot in `pages/<name>.html` from a
loopback fixture server and drives the **windowed shell
path** (`ShellApp::navigate_to` → per-site renderer →
broker → frame; in-page find over IPC). An entry passes
when a frame is presented, the renderer-reported document
title contains the expected substring, and in-page find
locates the expected text marker in the renderer's DOM.
`TOTAL` is the corpus pass rate the M3 gate publishes;
`baseline.tsv` freezes the measured per-site outcomes
(exit non-zero on regression). `--verbose` prints the
per-entry detail. Regenerate the baseline only when
recording a new measured baseline, with the change
described in the task Result.

## Why snapshots, not live fetches

The first form of this harness fetched the sites live.
On the measurement machine (2026-12-22) every external
fetch through Spiral timed out: this network has no IPv6
route, public resolvers return AAAA first, and Spiral's
dialler tries addresses sequentially, spending the whole
request timeout on the unreachable v6 address (IPv4
connects fine — verified outside Spiral). Live fetching
is also non-deterministic run-to-run. Snapshots make the
corpus hermetic and CI-runnable while still measuring
real sites' actual HTML through the full binary path.
Live fetching returns when dialling is robust to
unreachable address families (filed in M3-46).

Snapshots were recorded 2026-12-22 with a desktop browser
user-agent, redirects followed, capped at 3 MB:
`example.com`, `wikipedia.org`, `gnu.org`, `kernel.org`,
`python.org`, `rust-lang.org`, `debian.org`,
`neverssl.com`. (`w3.org` refused the fetch with a bot
challenge and was replaced by `debian.org`.) Pages are
served as recorded, with one sanitising edit: a CodeQL
autofix (2026-12-22) rewrote `debian.html`'s inline
`onchange` handler to validate its navigation target
before use. Subresources they reference are not
loaded by Spiral yet (stylesheets/images) or resolve
against the loopback origin (same-origin scripts), which
404 harmlessly.

## Renderer binary

The harness locates the workspace-built `spiral-renderer`
(its own standalone `target/` has none): it honours
`SPIRAL_RENDERER_PATH`, else searches the workspace
`target/{debug,release}` (same profile first), else builds
it (`cargo build -p spiral-browser --bin spiral-renderer`,
in the harness's profile) — so the accept command works
from a clean tree. Building takes a minute or two the
first time.
