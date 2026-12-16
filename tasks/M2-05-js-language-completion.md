---
id: M2-05
title: JS language completion — globals, Promise, classes, Proxy/Reflect, structuredClone
status: todo
branch:
agent:
depends_on:
  - M1-02
owns:
  - crates/spiral-vortex/
accept:
  - "cargo test -p spiral-vortex"
  - "just check"
---

# M2-05 — JS language completion — globals, Promise, classes, Proxy/Reflect, structuredClone

globalThis registration, Promise + async/await completion, class semantics (closures capture-by-reference, fixing the current capture-by-copy deviation), Proxy + Reflect (GAP priority item with no June packet), and structuredClone. Gate: Test262 smoke subset (M1-02) improves or holds per-area percentages; no area regresses.
