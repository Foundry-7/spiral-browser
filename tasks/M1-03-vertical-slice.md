---
id: M1-03
title: Vertical slice — real fetch to rendered PNG
status: done
branch: task/M1-03
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on:
  - M1-01
owns:
  - crates/spiral-network/src/
  - crates/spiral-network/tests/
  - crates/spiral-network/Cargo.toml
  - crates/spiral-browser/src/
  - crates/spiral-browser/tests/
  - crates/spiral-browser/Cargo.toml
  - crates/spiral-filter/src/
  - Cargo.lock
accept:
  - "cargo test -p spiral-network"
  - "cargo test -p spiral-browser"
  - "just check"
---

# M1-03 — Vertical slice

The first honest end-to-end path. Today the binary renders a hardcoded
hello-world display list and does not directly depend on or invoke the
parser, JS, network, or filter crates (Gyre is linked only transitively
via `spiral-paint` types); the HTTP client logs a resolved IP and
returns an empty 200. This task wires the real chain for one fixture
page and deletes the stub behaviour it replaces. JavaScript execution
in the slice is out of scope (Vortex binds in M2); the slice proves
fetch/parse/layout/paint/render with real bytes.

## Deliverable shape (binding)

- **Real fetch.** `spiral-network`'s client performs a real HTTP/1.1
  exchange (hyper over TCP; rustls/https where the wiring allows,
  http is the slice requirement) using the workspace dependency
  entries that already exist at the root. The fabricated empty-200
  stub construction must not remain in the dialling path: success
  responses come from the wire (real status, headers, body —
  including non-200 statuses passed through faithfully), and
  connect/DNS/timeout failures surface as errors. Existing
  stub-behaviour tests in `spiral-network` must be migrated to
  hermetic loopback-server tests preserving their intent
  (status/body/error cases), not deleted to make the suite green.
- **Hermetic evidence.** Every network test runs against a server
  bound to 127.0.0.1 on an ephemeral port inside the test. No
  accept command may depend on external network reachability.
- **Binary path, not just library.** The `spiral-browser` binary
  itself fetches a fixture page over http://127.0.0.1 and renders
  it through filter (the default `spiral-filter` policy via the
  core `FilterHook` the network client already accepts) →
  `spiral_fmt::parse_html` → Gyre block layout → `spiral-paint`
  display list → `SoftwareRenderer` PNG written to a file. The
  hardcoded hello-world frame must no longer be the binary's
  render path for a fetched page (remove it, or gate it behind an
  explicit non-default mode the slice does not use).
- **Integration proof.** A test in an owned crate asserts the PNG
  output: file exists, starts with the PNG signature, is non-empty,
  differs between two different fixture pages, and is byte-identical
  across re-runs of the same fixture (or the Result documents the
  nondeterminism source). The Result records both PNGs' sizes and
  sha256, and the rendered PNG is included in the hand-in evidence
  (committed artefact or PR attachment — the Result gives the path
  either way).
- **Scope fences.** No JavaScript execution, no windowed shell
  work, no STATE.md edits (orchestrator wave update records the
  slice). All scratch stays inside the worktree under `.agent/`;
  test servers bind loopback only.

## Result

Done. Real fetch → filter → parse → layout → paint → PNG, proven by
hermetic loopback tests and the committed fixture renders.

### What changed

- `spiral-network`: `Client<R>` and `HttpClient` now perform a real
  HTTP/1.1 exchange (hyper over TCP, origin-form request target,
  `Host`/`User-Agent`/`Connection: close`). Responses come from the
  wire (real status/headers/body, non-200 passed through faithfully);
  connect/DNS/timeout failures surface as `Error::Network`. `https://`
  is rejected explicitly (TLS pending). Stub tests migrated to
  loopback-server tests (`tests/http_client.rs`,
  `tests/filter_hook.rs`), preserving status/body/error intent.
- `spiral-browser`: new `slice` module (`fetch_and_render`,
  `render_html`, `fetch_render_and_write`) — filter (default policy)
  → `spiral_fmt::parse_html` → Gyre block layout → `PaintEngine` plus
  text ops at layout positions → `SoftwareRenderer` PNG. Binary
  defaults to the slice (`--url`, `--out`); `--hello` keeps the
  Phase 1 frame as an explicit non-default mode. Fixtures in
  `tests/fixtures/` (alpha/beta HTML + rendered PNGs) and
  `tests/slice_integration.rs` (signature, non-empty, differs,
  byte-identical re-runs, typed failure).
- `Cargo.lock` updated for hyper/hyper-util/http-body-util.

### PNG evidence

- `crates/spiral-browser/tests/fixtures/alpha-slice.png` — 5662 bytes,
  sha256 `f72ff8dbb3da391e47fa4398ad87892ee611858ab917e981b08c73fadf0d404c`
- `crates/spiral-browser/tests/fixtures/beta-slice.png` — 6416 bytes,
  sha256 `e76038b448173657e25402d76476635232fc57051c5530b540e59c4609fd6a2d`

### Commands run (all outcomes observed)

- `cargo test -p spiral-network` — PASS (38 tests: 13 unit + 9 filter
  + 16 http_client, 0 failed).
- `cargo test -p spiral-browser` — PASS (33 tests: 25 unit + 1 surface
  + 7 slice integration, 0 failed).
- `just check` — PASS (`=== just check: ALL GREEN ===`; fmt, clippy
  `-D warnings`, full workspace tests, build, orphan audit,
  tool-coverage, doc-drift).
- Binary end-to-end (loopback server + `cargo run -p spiral-browser`):
  alpha and beta fixtures rendered distinct deterministic PNGs
  matching the sizes/hashes above.
- `bash scripts/doctor.sh` — healthy.

### Left open

- HTTPS/rustls hand-off (client rejects `https://` explicitly until
  then); HickoryResolver still resolves loopback stubs (the slice
  uses URLs by IP-literal/host via the fixed test resolver pattern);
  paint text is a slice bridge (PaintEngine emits backgrounds;
  `build_text_ops` adds runs) until spiral-paint grows text painting;
  `spiral-ui`/`spiral-imagedecoder` deps in `spiral-browser` are
  pre-existing and unused by the slice (manifest warnings, not
  introduced here).
