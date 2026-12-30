---
id: M4-42
title: Spellcheck with local dictionaries
status: todo
branch:
agent:
depends_on:
  - M3-55
  - M3-70
owns:
  - crates/spiral-browser/src/spellcheck.rs
  - crates/spiral-browser/src/window.rs
  - crates/spiral-render/
  - crates/spiral-browser/tests/spellcheck.rs
  - tasks/M4-42-spellcheck.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test spellcheck"
  - "just check"
---

# M4-42 — Spellcheck with local dictionaries

## Goal

1. Editable-field spellchecking with local dictionaries per language (bundled/open dictionary format, user-installed signed dictionary packs only on explicit action, never silent download): word tokenisation, misspelled underline rendering, suggestion menu and add/ignore-word per profile.
2. Respect `spellcheck=false`, `lang` attributes, input types/contenteditable and IME composition (no false underlines during composition from M3-70); disabled on password fields.
3. Performance: asynchronous/batched checking on the retained loop without blocking typing; bounded dictionary/cache memory; dictionary packs validated/versioned.
4. Prove misspelling/suggestion/ignore/add-word and privacy (no network on typing) via `spellcheck` tests.

## Reachability

Renderer editable-field text → browser/renderer spellcheck module with local dictionaries → paint underline + suggestion UI. Prove with `spellcheck` tests.

## Result

_Not started._
