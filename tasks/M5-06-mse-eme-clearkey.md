---
id: M5-06
title: Media Source Extensions and EME/ClearKey
status: todo
branch:
agent:
depends_on:
  - M3-04
  - M4-14
owns:
  - crates/spiral-core/src/lib.rs
  - crates/spiral-media/
  - crates/spiral-browser/
  - crates/spiral-vortex/
  - crates/spiral-crypto/
  - crates/spiral-browser/tests/page_media.rs
  - docs/decisions/
  - tasks/M5-06-mse-eme-clearkey.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test page_media mse"
  - "cargo test -p spiral-browser --test page_media clearkey"
  - "just check"
---

# M5-06 — Media Source Extensions and EME/ClearKey

## Goal

1. Implement the M3-04 ADR's MSE path: `MediaSource`, `SourceBuffer`
   append/remove/sequence-mode for the green-lit containers, enough to play
   a script-fed segmented stream through `<video>` with bounded buffer and
   timestamp validation; no whole-stream buffering.
2. Implement the EME subset the ADR allows: `navigator.requestMediaKeySystemAccess`,
   `MediaKeys`/`MediaKeySession`, ClearKey key system and its licence flow;
   only vetted crates (no hand-rolled AES) and keys held in memory, never
   persisted or logged. Widevine and other CDMs stay default no behind the
   separate legal/trust ADR — this task adds no proprietary CDM.
3. Licence requests are network egress under the page's site and policy
   (not an agent ledger path); the renderer never sees raw CDM binaries or
   bypasses the browser's origin checks. MSE/EME state and session ids are
   origin-scoped.
4. Prove a loopback segmented stream plays via MSE and a ClearKey-encrypted
   fixture decrypts/plays only after the licence exchange; refused licence
   or unsupported key system fails closed. If the ADR rejects MSE or EME,
   this task becomes the recorded no-go decision and follow-up tickets.

## Integration sketch

Renderer `MediaSource`/`SourceBuffer` and `MediaKeys` JS bindings →
`spiral-media` demux/decrypt in the renderer → browser-owned egress client
for licence requests under the page site/policy → decrypted frames through
the M4-14 display/audio path. Any new IPC message bumps
`PROTOCOL_VERSION`; key material never enters logs or disk, and 64 MiB
framing/pixel caps still apply.

## Reachability

`main.rs --window` → renderer page script MSE/EME calls → `spiral-media`
decode/decrypt → `<video>`/`<audio>` display/audio path. Prove with
`page_media` MSE/ClearKey loopback cases.

## Result

_Not started._
