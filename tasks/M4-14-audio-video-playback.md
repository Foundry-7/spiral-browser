---
id: M4-14
title: Audio and video playback core — HTML media elements
status: todo
branch:
agent:
depends_on:
  - M3-04
  - M3-71
owns:
  - crates/spiral-core/src/lib.rs
  - crates/spiral-media/
  - Cargo.toml
  - AGENTS.md
  - crates/spiral-browser/
  - crates/spiral-vortex/
  - crates/spiral-ipc/
  - docs/architecture.md
  - docs/decisions/
  - tasks/M4-14-audio-video-playback.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-media media_"
  - "cargo test -p spiral-browser --test page_media"
  - "just check"
---

# M4-14 — Audio and video playback core

## Goal

1. Implement the M3-04 ADR's baseline non-DRM playback path: new
   `spiral-media` demux/decode core with software codecs for the
   royalty-free baseline it chooses (containers MP4/WebM/Ogg; codecs
   AV1/VP9/Opus/Vorbis/FLAC as green-lit, H.264/AAC only if the ADR records
   a licence decision), behind bounded memory/CPU/size limits and fuzz
   targets.
2. `<audio>` and `<video>` elements in the renderer: source selection,
   `poster` image, `play()`/`pause()`, `currentTime`, `duration`,
   `volume`/`muted`/`loop`, `ended`/`error`, and basic browser-rendered
   controls or keyboard actions; video frames composite into the page
   display list, audio plays through the browser process.
3. Media bytes are fetched only through the brokered loader under the
   document CSP (`media-src`/`default-src`) and site; the sandboxed renderer
   has no audio device or direct network access. Bounded streaming/buffering
   avoids loading whole videos into memory.
4. MSE/EME, WebVTT captions and WebCodecs are M4-15/M5-05/M5-06.

## Integration sketch

Renderer HTML media element → shared `SubresourceLoader`/broker fetch under
`media-src` → `spiral-media` demux/decode in the renderer (video frames into
the display list; audio PCM chunks over a bounded IPC stream to the browser
process) → browser audio output; playback controls/state travel over IPC.
Any new `IPCMessage` variants bump `PROTOCOL_VERSION` and keep framing
bounds; no renderer device access and no new sandbox allowlist.

## Reachability

`main.rs --window` → renderer page `<video>`/`<audio>` → media fetch/decode
→ Frame + audio output. Prove with `page_media.rs` loopback pages playing a
committed short clip, asserting playback state and rendered video pixels.

## Result

_Not started._
