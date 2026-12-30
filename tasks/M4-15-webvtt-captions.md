---
id: M4-15
title: WebVTT captions and HTML track rendering
status: todo
branch:
agent:
depends_on:
  - M4-14
owns:
  - crates/spiral-vortex/
  - crates/spiral-media/
  - crates/spiral-gyre/
  - crates/spiral-paint/
  - crates/spiral-render/
  - crates/spiral-browser/src/bin/spiral-renderer.rs
  - crates/spiral-browser/tests/page_media.rs
  - tasks/M4-15-webvtt-captions.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-media webvtt"
  - "cargo test -p spiral-browser --test page_media captions"
  - "just check"
---

# M4-15 — WebVTT captions and track rendering

## Goal

1. Parse WebVTT cue files (header, timestamps, cue settings, voice/style
   tags with safe markup escaping) in `spiral-media`, behind a bounded input
   and cue count; malformed files fail closed without panicking.
2. HTML `<track kind="subtitles|captions|descriptions" src srclang label default>`
   on `<video>` loads through the shared loader under CSP (`media-src` or
   policy decision recorded), selects the active track for the user's
   language/default, and follows `currentTime`/seek/cue changes.
3. Draw active cues over the video frame in the renderer at the video box
   with a minimal `::cue` style subset (colour, background, font), plus the
   TextTrack/Cue JS subset needed for track listing, mode and cuechange; no
   arbitrary HTML injection from cue text.
4. WebVTT in-band tracks remain a named leftover if not delivered; prove
   cues draw pixels and toggle with playback time in `page_media.rs`.

## Reachability

Renderer `load_page_fonts`-style loader path → `spiral-media` WebVTT parser
→ active cue text laid out by Gyre and painted over video by `spiral-render`
→ Frame. Prove with `webvtt` unit tests and `page_media` caption case.

## Result

_Not started._
