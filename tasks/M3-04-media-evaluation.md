---
id: M3-04
title: Media stack evaluation (baseline playback, codecs/licensing, MSE/ClearKey; Widevine gate)
status: done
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

Evaluation task: no code is made reachable by this task. The deliverable
is `docs/decisions/0057-media-stack.md` (with the companion research note
`docs/research/2026-12-media-stack.md`), and every implementation step it
green-lights is ticketed as its own task with behavioural accept:
M4-14 (playback core, `spiral-media`, bounded streaming fetch and the
browser audio service) is the first wiring from `main.rs --window` →
renderer media element → fetch/decode → Frame + audio output; M4-15
(WebVTT captions), M5-05 (WebCodecs) and M5-06 (MSE/ClearKey) follow.
No-go decisions (H.264/AAC/HEVC, Widevine/proprietary CDMs, encoders,
hardware decode, WebRTC) record their kept fallbacks and stay off.

## Result

Done (evaluation, no runtime code). Deliverables are
`docs/decisions/0057-media-stack.md` and the companion
`docs/research/2026-12-media-stack.md`, indexed in
`docs/decisions/README.md`. The decision:

- **Baseline non-DRM playback green-lit (M4-14):** new `spiral-media`
  demux/decode crate; WebM/Matroska, Ogg and ISO-BMFF/MP4 containers;
  royalty-free AV1/VP9 video and Opus/Vorbis/FLAC audio; bounded
  streaming fetch through the shared loader/broker under
  `CspFetchKind::Media` (not the 2 MiB whole-body image cap); decode in
  the sandboxed renderer behind the shared pre-allocation gate and
  `DrawImage` replaced-box path; mono/stereo PCM over a bounded IPC
  stream to a browser-owned audio sink with `cpal` as candidate, so no
  renderer sandbox rule is widened; poster through the M3-52 image
  path; basic controls/keyboard actions and the M4-15 WebVTT path.
- **Codec licensing recorded:** AV1, VP9, Opus, Vorbis and FLAC ship by
  default (published royalty-free grants). H.264, AAC and HEVC do not
  ship by default: any future shipping needs an owner-approved ADR
  recording the licence route and terms; fallback is the royalty-free
  baseline with a named unsupported-source error. AV2/VVC are horizon
  only in M6-07. Candidate pure-Rust decoders and admission gates
  (licence/`cargo deny`, conformance vectors, per-demuxer/codec
  cargo-fuzz targets, dimension/allocator/CPU limits, no workspace
  `unsafe`, no C/FFI codec builds, CI on all three platforms) are
  recorded in ADR 0057 and the research note; exact pins land in M4-14's
  `Cargo.lock`.
- **MSE/EME path green-lit as a bounded subset (M5-06):** MSE for WebM
  and (fragmented) MP4; EME ClearKey (`org.w3.clearkey`) only, strict
  JWK licence parsing, `cenc` AES-128-CTR decrypt through vetted
  RustCrypto `aes` + `ctr` (no hand-rolled crypto), keys in memory only,
  licence egress under page site/CSP policy and not the agent ledger.
  Widevine/PlayReady/FairPlay default no behind a future legal/trust
  ADR. WebCodecs (M5-05) is decoders only (no encoders); WebRTC stays
  ADR-gated (M6-01); Web Audio reuses M4-14's sink while MediaRecorder
  compressed recording is a named M5-15 gap (no encoder green-lit).
- **Comparison with M3-52** and the container/codec/limits tables are in
  the research note (`docs/research/2026-12-media-stack.md`).

Reachability: evaluation only, no runtime code is made reachable; the
first wiring is M4-14, then M4-15, M5-05 and M5-06 (all existing task
files, none newly created). Leftovers/gaps all name existing owners:
in-band WebVTT tracks → M4-15; WebCodecs encoders → M5-05 (named gap);
MediaRecorder compressed recording and microphone capture → M5-15;
WebRTC → M6-01; AV2/VVC → M6-07. H.264/AAC/HEVC, Widevine/proprietary
CDMs and hardware decode are recorded no-go decisions with fallbacks,
revisited only if their trigger ADRs fire.

Commands run in this worktree (macOS; docs-only diff):

- `bash scripts/doctor.sh` — healthy.
- `bash -c 'ls docs/decisions/*-media-stack.md'` — printed
  `docs/decisions/0057-media-stack.md` (exit 0).
- `bash scripts/audit-doc-drift.sh` — OK: 0 findings across 19 checks
  (also `self-test` OK).
- `just check` — first run hit an unrelated pre-existing timing flake in
  `spiral-browser --test window_forms`
  (`cross_site_get_withholds_strict_and_failed_get_surfaces`,
  `navigate: Navigate("a navigation is already in progress")`);
  `cargo test -p spiral-browser --test window_forms cross_site_get_withholds_strict_and_failed_get_surfaces`
  passed on rerun, and a second full `just check` finished
  `=== just check: ALL GREEN ===` (fmt, clippy, workspace tests, build,
  orphan-exports, tool-coverage, doc-drift).

Deviation (path beyond `owns:`, per AGENTS §4): `docs/product-feature-map.md`
row 61/67 and two stale media lines were updated when M3-04 flipped to
`done` — the doc-drift audit names that file (`M3-04 is listed as
shipped but is not done`), so the exception applies.
