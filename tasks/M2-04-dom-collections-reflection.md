---
id: M2-04
title: DOM collections and attribute reflection IDL
status: claimed
branch: task/M2-04
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on:
  - M2-03
  - M1-01
  - M1-02
owns:
  - crates/spiral-dom/
  - crates/spiral-vortex/src/dom_bindings/
  - crates/spiral-vortex/src/builtins/
accept:
  - "cargo test -p spiral-dom -p spiral-vortex"
  - "just check"
---

# M2-04 — DOM collections and attribute reflection IDL

NodeList (live + static), HTMLCollection, DOMTokenList, Attr/NamedNodeMap, DocumentType surface, dataset camelCase mapping, and global attribute reflection (id/class/style/title/hidden/tabindex/contenteditable/inert/popover; lang/dir reflection lives in M2-12). JS bindings through dom_bindings with M1-01/M1-02 DOM subsets as the regression gate.
