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
broker → frame; in-page find over IPC). Each entry gets a
fresh shell, the retained event loop is pumped after first
paint, and an entry passes when a frame is presented, the
renderer-reported document title contains the expected
substring, in-page find locates the expected text marker
in the renderer's DOM, and the presented frame's pixels
match the reviewed reference in `references.tsv`
(dimensions plus an FNV-1a hash over the RGBA buffer).
`TOTAL` is the corpus pass rate the M3 gate publishes;
`baseline.tsv` freezes the measured per-site outcomes and
`references.tsv` the drawn pixels (exit non-zero on
regression). `--verbose` prints the per-entry detail,
including recorded stylesheet/image counts and how many
recorded assets the fixture server actually served.
`--only <name>` runs one entry (diagnosis; it refuses the
`--write-*` flags, which would truncate the files they
write). Regenerate either file only when recording a new
measured baseline, with the change described in the task
Result:

```
cargo run --release --manifest-path tests/real-site-corpus/Cargo.toml -- --write-references
cargo run --release --manifest-path tests/real-site-corpus/Cargo.toml -- --write-baseline
```

## Recorded subresources (M3-46)

Stylesheets and images are recorded with each snapshot:
`assets.tsv` maps each subresource URL exactly as written
in `pages/<name>.html` to a loopback path under
`pages/assets/<name>/`, and the fixture server rewrites
the served HTML to those paths, so the renderer loads the
site's real CSS and images with no external dial. Script
URLs are listed with no recorded file and rewrite to a
fast 404 (scripts were never recorded; inline scripts
still run, as before). Empty paths for stylesheets/images
mean the fetch failed at recording time (see below) and
also serve as fast 404s. Second-order references inside
recorded CSS (`@import`, CSS background images) are not
recorded; they resolve against the loopback origin and
404 quickly.

Two sites' stylesheets were originally deferred (`deferred-css.tsv`,
M3-46): with CSS applied, the renderer navigation exceeded the shell's
30-second budget on the measurement machine (python: about 514KB of
linked sheets; wikipedia: about 60KB of inline sheet — bisected
2026-12-27 by withholding CSS, after which both pages presented
cleanly). M3-96 fixed the CSS cascade cost in `spiral-gyre` and lifted
both rows: python and wikipedia now render with their recorded
stylesheets applied inside the budget, and `deferred-css.tsv` has no
active rows. The file and format remain for any future site that needs
the same hermetic deferral. Profiling and before/after numbers are in
`docs/research/2026-12-css-cost-m3-96.md`.

Recording-time misses (2026-12-27, re-probed 2026-12-30 for M3-96):
`gnu.org` was unreachable from the measurement machine (connection
timeouts over IPv4 and default families, `curl` and fetch both timing
out), so gnu's stylesheets and images are still recorded as missing and
its drawn reference pins the unstyled page. `kernel.org`'s ancient-IE
sheets (`ie.css`, `ie6.css`) return genuine upstream 404s.
Re-recording gnu is a hand operation with a browser user-agent (see the
task Result for the helper history); snapshots themselves are never
edited except the one documented sanitising edit below.

The neverssl title check now asserts the full
`NeverSSL — Getting you online`: the multi-byte title
loss observed by M3-06 was fixed by M3-59 (characters
after a non-ASCII one inside `<title>`), and this corpus
entry is its regression check through the binary path.
The example marker (`documentation examples`) names
visible body text: find-in-page skips hidden text
including `<title>` since M3-42, so the old marker, which
appeared only in the title, could no longer be found
honestly.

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
before use. Subresources recorded in `assets.tsv` are
served from `pages/assets/` as described above; scripts
rewrite to fast 404s.

## Renderer binary

The harness locates the workspace-built `spiral-renderer`
(its own standalone `target/` has none): it honours
`SPIRAL_RENDERER_PATH`, else searches the workspace
`target/{debug,release}` (same profile first), else builds
it (`cargo build -p spiral-browser --bin spiral-renderer`,
in the harness's profile) — so the accept command works
from a clean tree. Building takes a minute or two the
first time.
