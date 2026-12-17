---
id: M2-03
title: Template content fragments and DOM node kinds
status: claimed
branch: task/M2-03
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on:
  - M0-03
  - M1-01
owns:
  - crates/spiral-dom/
  - crates/spiral-fmt/
accept:
  - "cargo test -p spiral-dom -p spiral-fmt"
  - "just check"
---

# M2-03 — Template content fragments and DOM node kinds

Template contents become a DocumentFragment contents owner (WHATWG 13.2.6.4.14 and 4.12.3) instead of element children; add DocumentFragment and DocumentType node kinds to spiral-dom and thread them through the tree builder and fragment algorithm. WPT template/tree-construction subsets (M1-01 harness) must not regress.
