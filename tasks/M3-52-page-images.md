---
id: M3-52
title: Show images
status: claimed
branch: task/M3-52
agent: opencode/muse-ember-1.1
depends_on:
  - M3-51
owns:
  - crates/spiral-imagedecoder/
  - crates/spiral-gyre/
  - crates/spiral-paint/
  - crates/spiral-render/
  - crates/spiral-fmt/fuzz/
  - crates/spiral-browser/src/bin/spiral-renderer.rs
  - crates/spiral-browser/src/subresource.rs
  - crates/spiral-browser/tests/page_images.rs
  - Cargo.toml
  - deny.toml
  - docs/decisions/
  - docs/architecture.md
  - tasks/M3-52-page-images.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test page_images"
  - "just check"
---

# M3-52 — Show images

`<img>` draws nothing. `spiral-imagedecoder` reads PNG only (JPEG, WebP
and AVIF are stubs), and only tests and the demo frame use it.

## Goal

1. `<img>` loads through the M3-51 loader and draws, sized from its
   attributes, CSS or the file itself. A failed image shows its `alt`
   text.
2. PNG, JPEG, WebP and GIF (first frame) decode through vetted crates.
   AVIF ships or is recorded as a no-go in the ADR. SVG is out of scope
   and named as a gap.
3. CSS `background-image: url()` draws.
4. Size limits apply before pixels are allocated. Each decoder has a
   fuzz target.

## Integration sketch

Renderer loader (M3-51, `img-src`) → decoder inside the sandboxed
renderer → display list → frame. Image bytes are untrusted, so nothing
is decoded in the browser process.

## Reachability

`main.rs --window` → renderer → any page with an image.

## Result

_Not started._
