---
id: M2-01
title: Crate consolidation (net/network, css shim, stub crates)
status: todo
branch:
agent:
depends_on:
  - M1-03
owns:
  - crates/spiral-net/
  - crates/spiral-network/
  - crates/spiral-css/
  - crates/spiral-gpu/
  - crates/spiral-ui/
  - crates/spiral-paint/
accept:
  - "ADR records the merge/retire/freeze decision per crate"
  - "cargo test --workspace green with the consolidated graph"
  - "No crate in the workspace is both public-API-bearing and devoid of a non-test consumer"
---

# M2-01 — Crate consolidation

Candidates identified by the December 2026 audit: `spiral-net` (TLS/DNS
types) vs `spiral-network` (HTTP stub) overlap; `spiral-css` is a
deprecated shim kept only so Gyre needn't change imports; `spiral-gpu`
(49-line lib), `spiral-ui`, and `spiral-paint` are sub-200-line crates
whose public surfaces are currently justified by surface tests rather
than consumers. Decide per crate — merge, retire, or freeze behind an
explicit "Phase M3" note — and record it as an ADR in `docs/decisions/`.
Sequenced after M1-03 because the vertical slice reveals which seams
the real pipeline actually needs.
