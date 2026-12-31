---
id: M4-07
title: Responsive and deferred image delivery — picture, image-set, lazy loading
status: todo
branch:
agent:
depends_on:
  - M3-65
owns:
  - crates/spiral-fmt/
  - crates/spiral-gyre/
  - crates/spiral-browser/src/bin/spiral-renderer.rs
  - crates/spiral-browser/tests/page_images.rs
  - tasks/M4-07-responsive-image-delivery.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test page_images picture"
  - "cargo test -p spiral-gyre image_set"
  - "just check"
---

# M4-07 — Responsive and deferred image delivery

## Goal

1. `<picture>` with `<source type>` support probing (using the M3-52 format
   list) and `media` condition evaluation, falling back to `<img>` when no
   source matches; share candidate selection with M3-65's `srcset`/`sizes`
   so `picture` and `img` cannot disagree.
2. CSS `image-set()` candidate selection for `background-image` using the
   same resolution/type rules, with quoted and unquoted URL/strings.
3. `loading="lazy"` defers images until near the viewport and loads them on
   scroll/resize through the same bounded `SubresourceLoader`; `decoding="async"`
   and `fetchpriority="high|low"` (plus `<link rel="preload" as="image">`)
   order work honestly without bypassing CSP `img-src`, SRI, type or budget
   checks.
4. All candidate selection, skip and refusal paths are covered by a loopback
   `page_images` test that records which candidates were requested.

## Reachability

Renderer document/style collection (`collect_image_refs`) → candidate
selection → `SubresourceLoader` fetch → decoder → layout/paint image store.
Lazy triggers come from the existing scroll/resize notifications. Prove with
`page_images.rs` `picture`/`lazy` cases and `image_set` Gyre tests.

## Result

_Not started._
