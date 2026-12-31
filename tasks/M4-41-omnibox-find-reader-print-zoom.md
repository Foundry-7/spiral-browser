---
id: M4-41
title: Omnibox, find completion, reader, print and zoom
status: todo
branch:
agent:
depends_on:
  - M3-02
  - M3-42
  - M3-53
  - M3-63
owns:
  - crates/spiral-browser/src/omnibox.rs
  - crates/spiral-browser/src/find.rs
  - crates/spiral-browser/src/reader.rs
  - crates/spiral-browser/src/print.rs
  - crates/spiral-browser/src/window.rs
  - crates/spiral-browser/tests/surfaces.rs
  - tasks/M4-41-omnibox-find-reader-print-zoom.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test surfaces"
  - "just check"
---

# M4-41 — Omnibox, find completion, reader, print and zoom

## Goal

1. Omnibox: local suggestions from history/bookmarks/open tabs only, user-selectable search engines with keyword triggers, URL-vs-search disambiguation and no network suggestion calls; keyboard navigation and safe display of suggestion text.
2. Find completion: Unicode case folding, diacritic/width matching rules recorded, cross-node/multi-line spans, current/total count and scroll-to-match through M3-42's hidden-text filtering.
3. Reader mode (local extraction into a clean document, no service), print and print-to-PDF through the paint/display-list seam with paged layout and backgrounds option, page zoom and text-only zoom persisted per origin; shortcuts/menu entry points.
4. Prove omnibox local-only ranking, cross-node find, print-to-PDF deterministic output bytes and per-origin zoom via `surfaces` tests; PDF viewer remains M5-24.

## Reachability

`main.rs --window` → shell surfaces → browser data/find/print modules → renderer DOM/find/display list. Prove with `surfaces` tests.

## Result

_Not started._
