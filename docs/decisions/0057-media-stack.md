# ADR 0057 — Media stack: royalty-free playback, codec licensing, MSE and ClearKey

- **Date:** 2026-12-31
- **Status:** Accepted (evaluation decision; implementation follows in
  M4-14, M4-15, M5-05 and M5-06 for owner review)
- **Task:** M3-04
- **Builds on:** ADR 0037 (confined renderer spawn), ADR 0039 (renderer
  socket broker), ADR 0041 (page script execution in the renderer), ADR
  0044 (shared subresource loader), ADR 0045 (image format coverage),
  ADR 0033 (integration-first process)
- **Companion research:** [`docs/research/2026-12-media-stack.md`](../research/2026-12-media-stack.md)
  (candidate crates surveyed, gate details and comparison with M3-52)
- **Supersedes:** nothing.

## Context

Spiral has no media playback yet: `<audio>` and `<video>` draw nothing,
there is no media crate, and the subresource loader deliberately buffers
small files under a 2 MiB per-fetch / 8 MiB per-page cap. PLAN's
media/DRM decision gate asks for MSE/ClearKey before any Widevine
conversation, with Widevine default no, and the 2026-12-31 platform plan
widened M3-04 to decide baseline non-DRM playback, container/codec
licensing, WebVTT, WebCodecs and MSE/EME/ClearKey.

The existing boundaries are the starting point:

- Page bytes arrive through the renderer's brokered client
  (`spiral-network`) under the document `SecurityContext`; the policy
  suite already knows a `Media` CSP fetch kind (`media-src` →
  `default-src`), and the client has a streaming GET path
  (`get_streaming_for_kind`).
- Renderers are sandboxed with network denied (macOS deny-default
  Seatbelt, Linux Landlock/seccomp, Windows AppContainer), and the
  macOS profile allows no audio services or device access. Audio output
  must therefore be browser-owned; no renderer sandbox rule is added.
- Images (ADR 0045) established the decode pattern: fetch in the
  sandboxed renderer, one pre-allocation size gate (16384 pixels per
  side, 16,777,216 total pixels), a 256 MiB per-page decoded-byte budget,
  per-decoder fuzz targets, and pixels through the shared
  `DrawImage`/`ImageStore` display path. Media differs because playback
  is long-lived and streaming, not a one-shot whole-body decode.

## Decision

### 1. Baseline non-DRM playback (green-lit: M4-14)

1. **One bounded media crate.** M4-14 creates `spiral-media` for the
   demux/decode core (bounded container demuxers, codec wrappers behind
   Spiral-owned traits, WebVTT later in M4-15). Dependency direction
   stays down toward `spiral-core`.
2. **Renderer decodes; browser owns sound and sockets.** Media and
   caption bytes go through the shared loader/broker with
   `CspFetchKind::Media` (`media-src` → `default-src`) per hop, plus the
   existing site, egress, filter, mixed-content, HSTS, cookie and Local
   Network Access rules. The loader gains a streaming media entry for
   bounded in-flight buffering (initial caps: 8 MiB compressed input
   ahead per active stream, 4 MiB metadata/cue tables, 4 active media
   fetches per page); whole files are never loaded into memory. Video is
   decoded in the sandboxed renderer behind the shared pre-allocation
   gate and drawn through the M3-52 replaced-box `DrawImage` path, with
   at most 3 decoded frames queued per element and decoded media bytes
   sharing the page's 256 MiB budget. Audio decodes to mono/stereo PCM
   in the renderer and travels over a bounded IPC stream (chunks ≤ 64
   KiB, at most 250 ms ahead, browser credit/backpressure) to a
   browser-process audio service backed by an injectable device sink
   (`cpal` candidate; production backend only in the browser). Pause,
   seek, loop wrap, navigation, tab close and renderer death flush the
   stream. A device failure is a typed browser error, not a silent
   pretend-success; the renderer gains no device and no sandbox rule.
   New IPC messages bump `PROTOCOL_VERSION`.
3. **Elements and output.** `<audio>`/`<video>` with `src`/`<source>`
   selection, `poster` (through the existing image loader/decoder under
   `img-src`), `play()`/`pause()`, `currentTime`, `duration`,
   `volume`/`muted`/`loop`, `ended`/`error`, and basic
   keyboard/browser-rendered controls. Seeking within buffered data is
   immediate; beyond it the stream reopens and skips bounded prefix
   data (bounded `Range` use where the client exposes it). Refused or
   unsupported media fires `error`, draws poster/fallback, and never
   breaks the page or other elements.
4. **Captions (M4-15).** WebVTT parses in `spiral-media` behind input
   and cue-count caps (markup treated as text, never injected HTML);
   `<track>` loads under `Media`, follows playback time/seek, and draws
   cue boxes over the video box with a minimal `::cue` style subset and
   the TextTrack/Cue JS subset. In-band WebVTT tracks remain M4-15's
   named leftover if not delivered there.

### 2. Containers, codecs and the licensing decision

1. **Containers green-lit:** WebM/Matroska (EBML subset), Ogg (Opus,
   Vorbis, FLAC mappings) and ISO-BMFF/MP4 including fragmented MP4.
   Demuxers are written in `spiral-media` against the published
   container specifications, bounded and fuzzed; a general media
   framework's demuxers are not adopted for the multi-track/video/CENC
   path.
2. **Codecs shipped by default are royalty-free only:** **AV1**, **VP9**,
   **Opus**, **Vorbis**, **FLAC**. Pairings: WebM AV1/VP9 with Opus/Vorbis;
   Ogg Opus/Vorbis/FLAC; MP4 AV1/VP9 with Opus/FLAC.
3. **H.264, AAC and HEVC do not ship by default.** Each carries paid
   patent-pool terms that vary by use and time; shipping any of them
   requires a later ADR recording the owner-approved licence route and
   its terms. Until then there is no default build dependency, no
   platform media framework and no hardware decode path. A page offering
   only those codecs gets a named unsupported-source `error`; the
   fallback is the royalty-free baseline, with no telemetry or codec
   download.
4. **AV2 and VVC are horizon only**, tracked by M6-07 and not committed
   here. MP3, ALAC and other non-baseline codecs are out of scope.
5. **Vetted pure-Rust decoders with admission gates.** Candidates
   checked 2026-12-31 (details and alternatives in the research note):
   AV1 `rav1d` or `rusty_av1d` (BSD-2-Clause, pure-Rust no-assembly
   build; C `dav1d` and AGPL `rav1d-safe`/`zenavif` rejected); VP9
   `rusty_vp9` (Apache-2.0) or `vp9dec` (MIT); Opus `opus-decoder`
   (MIT/Apache-2.0, no unsafe) or `rusty-opus` (BSD-3-Clause); Vorbis
   and FLAC from Symphonia (MPL-2.0) or `lewton`/`claxon`. No C/FFI
   codec builds, no nasm/CMake build step unless explicitly justified and
   verified on all three CI platforms. M4-14 pins the chosen versions in
   `Cargo.lock` only after: `cargo deny` licence/advisory/source clean;
   conformance vectors pass; a cargo-fuzz target per demuxer and codec
   (plus WebVTT in M4-15) survives malformed input without panic or
   over-allocation; dimension/allocator/CPU limits hold; and workspace
   crates add no `unsafe`. ClearKey's cipher uses RustCrypto `aes` +
   `ctr` plus `zeroize` (MIT/Apache-2.0, vetted wrapper, no hand-rolled
   crypto).

### 3. MSE, EME/ClearKey, and the gated surfaces

1. **MSE (M5-06):** `MediaSource`/`SourceBuffer` subset for WebM and
   MP4 (including fragmented MP4) with append/remove/sequence-mode,
   bounded buffered ranges and timestamp validation, feeding the same
   `spiral-media` demux/decode and M4-14 display/audio path; no
   whole-stream buffering. Ogg stays HTML-media-only in the baseline.
   MSE state is origin-scoped and torn down with navigation.
2. **EME subset (M5-06):** ClearKey (`org.w3.clearkey`) only, through
   `navigator.requestMediaKeySystemAccess`, `MediaKeys` and
   `MediaKeySession`: strict JWK licence parsing (`kty: oct`, `kid`,
   `k` base64url, AES-128), `cenc` AES-128-CTR subsample decryption via
   the vetted crates, keys in memory only and zeroized on close, never
   persisted or logged, origin-scoped session ids. Licence requests are
   page network egress through the browser client under the document's
   site and Connect/CSP policy (not the agent egress ledger); the
   renderer never gets a raw socket or CDM binary.
3. **Widevine and proprietary CDMs: default no.** PlayReady, FairPlay
   and Widevine require a separate legal/trust ADR with owner sign-off;
   until then those key systems are refused (`NotSupportedError`), no
   CDM is downloaded or bundled, and ClearKey is the only EME key system.
4. **WebCodecs (M5-05):** decoders only — `VideoDecoder`/`VideoFrame`,
   `AudioDecoder`/`AudioData`, `ImageDecoder` layered on the chosen
   `spiral-media`/M3-52 decoders, honest `isConfigSupported`, bounded
   queues/memory/time, explicit close, page-supplied bytes only. No
   encoders (`VideoEncoder`/`AudioEncoder`/`ImageEncoder`) are green-lit;
   they need a separate encoder/licence ADR and are a named gap in
   M5-05.
5. **WebRTC stays ADR-gated:** M6-01 evaluates APIs, codecs, ICE/STUN/
   TURN egress and DTLS-SRTP before implementation; capture devices stay
   out of the sandboxed renderer and the fallback is no WebRTC.
6. **Web Audio / MediaRecorder (M5-15):** Web Audio PCM rendering and
   `decodeAudioData` reuse M4-14's audio sink and the chosen decoders;
   compressed recording (MediaRecorder) needs an encoder, which this ADR
   does not green-light, so it is a named M5-15 gap; microphone capture
   remains out of scope until a device-capture permission path exists.

## Consequences

- Pages play royalty-free audio/video, draw poster frames and WebVTT
  captions, and later get MSE and ClearKey encrypted streams entirely in
  the sandboxed renderer with audio output in the browser process; no
  renderer sandbox rule is widened for media.
- `spiral-media` and pure-Rust decoder crates enter the dependency graph
  under the licence gate; each demuxer/decoder is a fuzzed surface, and
  audio output adds a browser-side OS audio dependency whose Linux build
  requirement must be verified in M4-14 CI.
- Pages using only H.264/AAC/HEVC, Widevine/proprietary CDMs, compressed
  recording, hardware decode or WebRTC fail closed with named errors or
  stay absent; there is no hidden fallback to a platform media stack.
- Measurement and revisit triggers: real-site corpus demand (M3-99/
  M4-35) and page_media playback pixel/PCM proof (M4-14), caption pixel
  proof (M4-15), WebCodecs/MSE/ClearKey proofs (M5-05/M5-06), a
  candidate crate failing a gate (use its listed alternative or record
  a no-go), an owner-approved H.264/AAC/HEVC licence decision, a
  Widevine legal/trust ADR, a future encoder ADR, and M6-01/M6-07
  outcomes.
- No implementation step is green-lit without a ticketed behavioural
  accept: M4-14, M4-15, M5-05 and M5-06 already exist; M6-01, M6-07 and
  M5-15 own the gated/watch surfaces, and every no-go fallback above is
  recorded rather than left as a silent gap.

## Wiring

M3-04 is evaluation only: it makes no runtime code reachable. The first
wiring is M4-14 (`spiral-media`, the bounded streaming media fetch,
`<audio>`/`<video>` in the renderer and the browser audio service),
followed by M4-15 (WebVTT/captions), M5-05 (WebCodecs) and M5-06
(MSE/ClearKey).