---
id: M5-05
title: WebCodecs — VideoDecoder, AudioDecoder and ImageDecoder subset
status: todo
branch:
agent:
depends_on:
  - M4-14
  - M3-83
owns:
  - crates/spiral-vortex/
  - crates/spiral-media/
  - crates/spiral-browser/src/bin/spiral-renderer.rs
  - crates/spiral-browser/tests/page_webcodecs.rs
  - tasks/M5-05-webcodecs.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test page_webcodecs"
  - "just check"
---

# M5-05 — WebCodecs subset

## Goal

1. Implement the WebCodecs decoder/frame surface used by media editors and
   sites: `VideoDecoder` + `VideoFrame`, `AudioDecoder` + `AudioData`, and
   `ImageDecoder`, with `configure`/`decode`/`flush`/`close`, key/chunk
   validation and honest `isConfigSupported` backed by the M3-04/M4-14
   codec list.
2. Run codecs in the sandboxed renderer using the vetted software decoders
   from `spiral-media`; bytes are page supplies only (no capture devices,
   no file/network reads), with bounded queue sizes, output memory and
   decode time. Encoders ship only if the M3-04 ADR explicitly green-lights
   them; otherwise record as a named gap.
3. Bridge frames to Canvas 2D (`drawImage`) and media elements without
   exposing raw pointers; frames are explicitly closed and have deterministic
   lifetime/error messages.
4. Prove decode of a committed compressed video/audio/image chunk into
   pixels/samples via `page_webcodecs.rs` and unsupported-config refusal.

## Reachability

Renderer page script → Vortex WebCodecs bindings → `spiral-media` codec
backends in the renderer → `VideoFrame`/`AudioData`/`ImageDecoder` objects
→ canvas/media output. Prove with `page_webcodecs` and sandboxed renderer
tests.

## Result

_Not started._
