---
id: M3-04
title: Media stack evaluation (baseline playback, codecs/licensing, MSE/ClearKey; Widevine gate)
status: claimed
branch: task/M3-04
agent: opencode/openrouter/~deepseek/deepseek-flash-latest
depends_on:
  - M3-01
  - M3-24
owns:
  - crates/spiral-browser/
  - docs/research/
  - docs/decisions/
  - tasks/M3-04-media-evaluation.md
accept:
  - "bash -c 'ls docs/decisions/*-media-stack.md'"
  - "bash scripts/audit-doc-drift.sh"
---

# M3-04 — Media stack evaluation

Evaluate the media stack per PLAN and the 2026-12-31 platform plan. Deliver
`docs/decisions/NNNN-media-stack.md` covering:

1. **Baseline non-DRM playback:** `<audio>`/`<video>` progressive playback,
   container/codec baseline (WebM/Ogg/MP4; royalty-free AV1/VP9/Opus/Vorbis/
   FLAC first), audio output across the renderer sandbox/browser boundary,
   poster frames and WebVTT captions; compare with the M3-52 image plumbing.
2. **Codec licensing decision:** which codecs ship by default
   (H.264/AAC/HEVC only after a recorded licence decision; AV2/VVC horizon
   noted, not committed), vetted pure-Rust decoder options and fuzz/licence
   gates.
3. **MSE and EME/ClearKey paths** first as before; Widevine and other
   proprietary CDMs only after a legal/trust ADR — default is no (PLAN
   decision gate). WebRTC stays ADR-gated after implementation; WebCodecs
   layers on the chosen decoders (M5-05).
4. Every implementation step it green-lights is ticketed as its own task
   with behavioural accept before this task is marked done; a no-go records
   the fallback kept. Implementation follow-ups already filed:
   M4-14 (playback core), M4-15 (WebVTT), M5-05 (WebCodecs) and M5-06
   (MSE/EME/ClearKey).

## Reachability

Evaluation task: no code is made reachable. The deliverable is
`docs/decisions/NNNN-media-stack.md`, and every implementation step it
green-lights is ticketed as its own task with behavioural accept before this
task is marked done.

## Result

_Not started._
