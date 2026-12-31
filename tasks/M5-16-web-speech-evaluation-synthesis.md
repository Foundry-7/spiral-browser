---
id: M5-16
title: Web Speech API evaluation and synthesis
status: todo
branch:
agent:
depends_on:
  - M5-15
  - M3-33
owns:
  - docs/decisions/
  - docs/research/
  - crates/spiral-browser/src/speech.rs
  - crates/spiral-browser/tests/page_speech.rs
  - tasks/M5-16-web-speech-evaluation-synthesis.md
  - CHANGELOG.md
accept:
  - "bash -c 'ls docs/decisions/*-web-speech.md'"
  - "cargo test -p spiral-browser --test page_speech"
  - "just check"
---

# M5-16 — Web Speech API evaluation and synthesis

## Goal

1. ADR and implementation for Web Speech synthesis: `speechSynthesis`/`SpeechSynthesisUtterance` over platform/on-device voices (reusing the M2-24/M2-31 advisory voice plumbing where appropriate), voice listing, rate/pitch/volume, queue/cancel, events, language matching.
2. Speech recognition: evaluate `SpeechRecognition` privacy/network model; default no cloud recognition; if a platform on-device engine exists, specify an opt-in path with explicit microphone permission through M4-43 and clear data-egress disclosure; otherwise record a no-go with fallback kept.
3. No audio/voice telemetry or hidden downloads; voices are local/OS or user-configured signed packs; synthesis output stays inside the browser audio path and cannot read credentials.
4. Prove synthesis lifecycle/events and voice selection via `page_speech` tests; ADR records recognition decision and any follow-up task.

## Integration sketch

Renderer page JS → Vortex Speech bindings → browser speech module/OS voices/audio output; microphone recognition (if ADR-goes) requires M4-43 permission broker and only browser/helper process opens the device. No renderer network/device access; any IPC bumps `PROTOCOL_VERSION`.

## Reachability

Page script → browser speech synthesis/audio output; recognition (if enabled) → permission → browser speech service → result events. Prove with `page_speech` tests.

## Result

_Not started._
