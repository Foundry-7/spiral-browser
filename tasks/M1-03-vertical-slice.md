---
id: M1-03
title: Vertical slice — real fetch to rendered PNG
status: todo
branch:
agent:
depends_on:
  - M1-01
owns:
  - crates/spiral-network/src/
  - crates/spiral-browser/src/
  - crates/spiral-filter/src/
accept:
  - "spiral-network Client::get performs a real hyper/rustls HTTP/1.1 exchange (no stub-200 path remains)"
  - "The binary renders a local fixture page (served over http://127.0.0.1) through filter → parse_html → Gyre block layout → paint → SoftwareRenderer to a PNG"
  - "An integration test asserts the PNG is non-empty and differs between two fixture pages"
  - "Screenshot of the rendered fixture attached to the PR"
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
