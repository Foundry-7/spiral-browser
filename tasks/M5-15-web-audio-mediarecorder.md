---
id: M5-15
title: Web Audio API and MediaRecorder
status: todo
branch:
agent:
depends_on:
  - M4-14
owns:
  - crates/spiral-vortex/
  - crates/spiral-media/
  - crates/spiral-browser/src/bin/spiral-renderer.rs
  - crates/spiral-browser/tests/page_audio.rs
  - tasks/M5-15-web-audio-mediarecorder.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-media audio_graph"
  - "cargo test -p spiral-browser --test page_audio"
  - "just check"
---

# M5-15 — Web Audio API and MediaRecorder

## Goal

1. Web Audio API subset: `AudioContext`/`OfflineAudioContext`, `AudioBuffer`/`AudioBufferSourceNode`, oscillator, gain, delay, biquad filter, stereo panner, analyser, channel splitter/merger, destination, scheduling/start/stop, suspend/resume/close; PCM rendered by `spiral-media` and played through M4-14's browser audio output.
2. AudioWorklet support (module loading, message ports, render quantum) sharing M4-28 worklet/messaging plumbing; `decodeAudioData` using M3-04/M4-14 codecs; bounded audio buffers and node counts.
3. MediaRecorder subset for Canvas capture (`canvas.captureStream`) and audio tracks where the M3-04 ADR green-lights container/codec muxing; microphone capture stays out of scope until a device-capture task/permission path exists (name the gap).
4. Prove deterministic offline rendering (sine/gain/filter output samples), real-time scheduling and recorder output via `audio_graph` unit tests and `page_audio.rs`.

## Integration sketch

Renderer JS audio graph → `spiral-media` PCM rendering in renderer → audio chunks over bounded IPC to the browser's existing M4-14 audio output device; AudioWorklet code stays in renderer sandbox. MediaRecorder muxes in renderer using in-memory streams; no direct device/network access.

## Reachability

Renderer page script → Vortex Web Audio bindings → `spiral-media` graph → browser audio output/Canvas stream. Prove with `page_audio` and `audio_graph` tests.

## Result

_Not started._
