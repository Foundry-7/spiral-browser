---
id: M3-04
title: Media stack evaluation (MSE/ClearKey; Widevine gate)
status: todo
branch:
agent:
depends_on:
  - M3-01
owns:
  - crates/spiral-browser/
  - docs/research/
  - docs/decisions/
accept:
  - "cargo test -p spiral-browser"
  - "cargo deny check"
  - "just check"
---

# M3-04 — Media stack evaluation (MSE/ClearKey; Widevine gate)

Evaluate the media stack per PLAN: MSE and ClearKey paths first, decoded via the existing image/media plumbing where possible. Widevine only after a legal/trust ADR — default is no (PLAN decision gate). Deliverable is the evaluation + decision record; implementation follows whatever it green-lights.
