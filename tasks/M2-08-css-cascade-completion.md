---
id: M2-08
title: CSS cascade completion — origins, inheritance, var() and calc()
status: claimed
branch: task/M2-08
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on:
  - M1-01
owns:
  - crates/spiral-fmt/src/css/
  - crates/spiral-gyre/src/style.rs
  - crates/spiral-gyre/src/lib.rs
accept:
  - "cargo test -p spiral-fmt -p spiral-gyre"
  - "just check"
---

# M2-08 — CSS cascade completion — origins, inheritance, var() and calc()

Cascade origins and ordering (UA/user/author/importance layers), inheritance, custom properties with var() substitution, and calc()/math-function resolution in computed values. Vendor-prefix handling stays minimal and documented. WPT css-cascade/css-variables subsets gate the work.
