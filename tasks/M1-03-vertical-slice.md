---
id: M1-03
title: Vertical slice — real fetch to rendered PNG
status: claimed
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
