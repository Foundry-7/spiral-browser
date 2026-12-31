# M3-04 — Media stack evaluation

- **Task:** M3-04 (evaluated 2026-12-31; decision in
  [ADR 0057](../decisions/0057-media-stack.md)).
- **Scope:** baseline non-DRM `<audio>`/`<video>` playback, container and
  codec baseline with a recorded licensing decision, MSE and
  EME/ClearKey, and the gates around Widevine, WebRTC, WebCodecs and
  encoders.
- **Method:** repository inspection at the M3-04 worktree head,
  primary specifications named below, and crates.io catalogue checks on
  2026-12-31. No runtime code was written for this evaluation task, so
  no harness number is claimed.

## 1. What the engine has to build on

The media path crosses three existing boundaries; the evaluation keeps
all three rather than adding a fourth.

| Boundary | What exists today | Consequence for media |
|---|---|---|
| Fetch policy | `spiral-network`'s client judges every hop with the document `SecurityContext`, filter, cookies, referrer, mixed content, HSTS and broker purpose; `SubresourceLoader` owns per-page limits; `CspFetchKind::Media` (`media-src` → `default-src`) already exists in `spiral-network::policy`. | Media and caption fetches use the same loader and client under `Media`; there is no media-specific network client. |
| Process isolation | The renderer runs sandboxed (`spiral-sandbox` deny-default Seatbelt on macOS, Landlock/seccomp on Linux, AppContainer/Job Object on Windows); every connection goes through the browser's socket broker (`spiral-browser::broker`). | Demux, decode and decryption stay in the renderer. Output devices and licence HTTP stay behind the browser boundary; no sandbox allowlist is widened. |
| IPC | Length-capped postcard frames over socket/pipe, 64 MiB cap, checksummed; `HelloMessage::PROTOCOL_VERSION` is 14; browser and renderer are on one shared message stream beside dedicated broker/storage channels. | Audio PCM needs its own bounded stream with much smaller chunks and flow control; any new message variant bumps the protocol version. |

Facts that constrain the design:

- `SubresourceLoader` currently buffers whole bodies under 2 MiB per
  fetch, 8 MiB per page and a 3-second first-paint budget (ADR 0044).
  Media cannot use that buffered entry point as-is: a video is larger
  and plays over time. `spiral_network::Client` already exposes
  `get_streaming_for_kind` returning a chunked `StreamingResponse`, and
  the buffered `request_with_headers` path already treats a caller
  `Range` header specially (bypassing cache and encoding), so the
  streaming plumbing exists.
- The M3-52 image path (ADR 0045) fetches through the shared loader,
  decodes only inside the sandboxed renderer, uses one pre-allocation
  size gate (16384 pixels per side, 16,777,216 pixels total), caps
  retained decoded bytes per page (`MAX_DECODED_BYTES` = 256 MiB), and
  sends pixels to the display list through `RenderImages`/`DrawImage`.
  Each image decoder has a cargo-fuzz target.
- The renderer's macOS deny-default profile allows one IPC socket, the
  program and dyld reads, and scratch/profile access — no CoreAudio,
  ALSA or WASAPI services and no network. Audio output must therefore
  live in the browser process; a renderer asking for a device would
  require a new sandbox rule and is not acceptable.
- The crate list has no `spiral-media` yet; `spiral-imagedecoder` is the
  precedent for a narrow, gated decode crate. `spiral-crypto` wraps
  `sha2` and `getrandom` only (no block cipher yet). `spiral-media` is
  therefore created by M4-14 (the task owns `Cargo.toml` and
  `crates/spiral-media/`).

## 2. Comparison with M3-52 image plumbing

| Concern | M3-52 images | Media (this ADR) |
|---|---|---|
| Bytes in | Buffered fetch through `SubresourceLoader::fetch_image` under `img-src`, ≤2 MiB per fetch, ≤8 MiB per page. | Streaming fetch through the same loader/client under `media-src`, with a bounded in-flight buffer and no whole-file cap; seeking reopens or discards bounded input. |
| Decode site | Sandboxed renderer. | Sandboxed renderer (demux, codec decode, ClearKey decrypt). |
| Decode gates | Header dimension gate before allocation; allocator limits; fuzz target per format. | Container size checks and per-frame dimension gate before allocation; decoder limits; fuzz target per demuxer and codec; bounded metadata and frame queue. |
| Lifecycle | One-shot at first paint and repaint when images settle; decoded pixels cached by URL for the render. | Retained per-element state across frames: play/pause, clock, seek, buffering, ended/error; only the current video frame (plus a small queue) is drawn; audio streams continuously over IPC. |
| Output | `ImageStore` + `DrawImage` in the display list; 256 MiB page decoded-byte cap shared across URLs. | Video frames use the same `DrawImage`/replaced-box path and share the page decoded-byte budget; audio PCM is the new cross-process output. |
| Failure | Missing or refused image falls back to `alt` text; page still renders. | Refused, unsupported or malformed media fires the element's `error` event and draws poster/fallback; other page content and other media elements are unaffected. |
| Metadata/text | None. | Poster reuses the image path (`img-src`); captions parse WebVTT in `spiral-media` and draw cue boxes over the video box (M4-15). |

The important difference is duration: images are bounded one-shot work
with a whole-body limit; media is a long-lived stream whose memory must
be bounded by buffers and queues rather than by a file-size cap.

## 3. Container and codec baseline

### 3.1 Green-lit containers

| Container | Demuxed subset | Used for |
|---|---|---|
| WebM / Matroska (EBML) | EBML header and segment, `Info`, `Tracks` (track entries, codec private data, timestamps), `Cluster`/`SimpleBlock`/`BlockGroup`, cues and seek head where present; laced audio only as needed by the chosen track; unknown elements skipped with bounds. | `<audio>`/`<video>` baseline and MSE (`audio/webm`, `video/webm`). |
| Ogg | Ogg pages and granule positions; Ogg Opus (`OpusHead`/`OpusTags`, RFC 7845), Ogg Vorbis headers/setup, Ogg FLAC (RFC 5334) mapping; chained/concatenated streams refused or only first logical stream played. | `<audio>` baseline; not an MSE MIME type in the baseline. |
| ISO-BMFF / MP4 | `ftyp`, `moov` track/sample tables, `mdat`; fragmented `moof`/`traf`/`tfhd`/`tfdt`/`trun` with `mvex`/`trex`; codec configuration boxes `av1C`, `vpcC`, `Opus`, `dfLa`; sample encryption boxes (`tenc`/`senc`/`saiz`/`saio`/`pssh`) for ClearKey. | `<audio>`/`<video>` baseline and MSE (`audio/mp4`, `video/mp4`). |

Container demuxers are implemented in `spiral-media` against the
published container specifications rather than pulled from a general
media framework: the baseline needs the same container parsed once for
A/V sync, bounded MSE append/remove, and CENC sample information, and
each parser is a small fuzzed surface. Symphonia's audio demuxers were
surveyed as an alternative (MPL-2.0, mature FLAC/Vorbis/Ogg/MKV/MP4
support) but do not cover video decode, fragmented MSE, or ClearKey
sample encryption in one stack; its codec crates remain candidates for
Vorbis and FLAC decode. The demuxers are not a licence-bearing
implementation of codec algorithms; they run only on loader/chunk
bytes in the sandboxed renderer.

### 3.2 Codecs and licence position

Default builds ship only codecs with published royalty-free patent
grants: **AV1** (video), **VP9** (video), **Opus** (audio), **Vorbis**
(audio) and **FLAC** (audio). The green-lit pairing is:

- WebM: AV1 or VP9 video with Opus or Vorbis audio.
- Ogg: Opus, Vorbis or FLAC audio.
- MP4: AV1 or VP9 video with Opus or FLAC audio.

| Codec | Patent/licence position used for this decision | Ships by default? |
|---|---|---|
| AV1 | AOMedia royalty-free patent grant (independent of the BSD-2-Clause source licence of a decoder). | Yes. |
| VP9 | Google's royalty-free VP9 grant for WebM/web use (independent of source licence). | Yes. |
| Opus | Xiph/RFC 6716+8251, BSD-style source and royalty-free codec. | Yes. |
| Vorbis | Xiph BSD-style source and royalty-free codec. | Yes. |
| FLAC | Xiph BSD-style source, lossless, no codec royalties. | Yes. |
| H.264/AVC | Patent-licensing pools with paid terms (terms vary by use and change over time). | **No** — only after a separately recorded licence decision. |
| AAC | Patent-licensing pools with paid terms. | **No** — only after a separately recorded licence decision. |
| HEVC/H.265 | Patent-licensing pools with paid terms; no royalty-free baseline comparable to AV1. | **No** — only after a separately recorded licence decision. |
| AV2 / VVC | No shipping browser/OS baseline yet; AV2 spec published May 2026 and VVC has no mainstream browser support. | Horizon only — M6-07 tracks, not committed. |

This is an engineering licensing decision, not legal advice. Shipping
H.264, AAC or HEVC later requires an owner-approved ADR that records the
licence route (paid pools, platform decoder, or other) and its terms;
until then no default build dependency, no platform media framework and
no hardware decode path is added. On a page that offers only H.264/AAC,
the media element fails with a named unsupported-source error and the
page continues; no telemetry or download of codec software occurs.

## 4. Vetted pure-Rust decoder options and admission gates

Decoders are wrapped behind Spiral-owned traits in `spiral-media`; the
exact crate version is pinned in `Cargo.lock` by M4-14 only after the
gates below pass. crates.io listings checked 2026-12-31:

| Codec | Candidate(s) and licence | Notes and alternatives |
|---|---|---|
| AV1 | `rav1d` 1.1.0 (BSD-2-Clause) or its pure-Rust fork `rusty_av1d` 1.3.0 (BSD-2-Clause), in the no-assembly build where a Rust API is usable; both descend from dav1d. | `rav1d` upstream builds asm with nasm by default and currently foregrounds a C-shaped API; `rusty_av1d` advertises a pure-Rust no-asm build and bit-exact conformance against the dav1d suite. Reject `dav1d` C/FFI (unsafe/build burden), and reject `rav1d-safe`/`zenavif` (AGPL-3.0-only/commercial, already rejected by ADR 0045). |
| VP9 | `rusty_vp9` 0.4.0 (Apache-2.0) or `vp9dec` 0.2.0 (MIT). | Both are pure Rust with official-vector conformance evidence; `rusty_vp9` has no dependencies and no build script, `vp9dec` is clean-room with SIMD kernels. Reject libvpx C bindings (C/FFI/builds). |
| Opus | `opus-decoder` 0.1.1 (MIT OR Apache-2.0) or `rusty-opus` 1.2.4 (BSD-3-Clause). | `opus-decoder` is decoder-only, `#![forbid(unsafe_code)]`, no FFI, and passes the 12 RFC 8251 vectors; `rusty-opus` is a newer decoder+encoder with SIMD kernels quarantined behind safe entry points. Reject `audiopus`/`libopus` C bindings (abandoned bindings, C/CMake build). |
| Vorbis | `symphonia-codec-vorbis` from Symphonia 0.6.1 (MPL-2.0) or `lewton` (MIT/Apache-2.0). | Symphonia also provides FLAC and shares one frame/sample API; enable only the chosen codec features. |
| FLAC | `symphonia-bundle-flac` from Symphonia 0.6.1 (MPL-2.0) or `claxon` (MIT/Apache-2.0). | Symphonia FLAC is rated Excellent with gapless support; choose one framework for both audio codecs if it passes gates. |
| Audio output (browser only) | `cpal` 0.18.2 (Apache-2.0). | Not a codec: browser-process device sink over CoreAudio/ALSA/WASAPI. Linux build needs ALSA development headers (`libasound2-dev`); M4-14 must prove Linux CI builds with the existing runner image or record/switch to a pure-Rust or runtime-loaded backend. Renderer never links or opens it. |
| ClearKey cipher | `aes` 0.9.x and `ctr` 0.10.x (RustCrypto, MIT OR Apache-2.0), plus `zeroize` (MIT OR Apache-2.0) for key buffers; wrapped in `spiral-crypto`/`spiral-media` by M5-06. | No hand-rolled AES or CTR; `aes`/`cbc`/`cipher`/`zeroize` are already in the dependency graph through other crates, and `Ctr128BE`/CENC subsample rules are validated against ISO/IEC 23001-7 vectors. `iso-cenc` 0.1.1 is an evaluated alternative but its own README calls it early/not-for-production; the small codec-private wrapper over RustCrypto is preferred. |

Admission gates every candidate must pass in the owning task before
shipping:

1. **Licence and supply chain.** Allowed by `deny.toml` (or a
   documented ADR exception), `cargo deny check` clean, no unknown
   git/source, pinned in `Cargo.lock`, no C/CMake/nasm/system-library
   build step unless explicitly justified and verified on macOS, Linux
   and Windows CI; workspace crates add no `unsafe` (the two existing
   FFI crates are unchanged).
2. **Conformance.** Official/reference vectors decode correctly for the
   claimed subset (AV1/VP9 bit-exact or equal to the reference decoder
   on test vectors; Opus/Vorbis/FLAC sample-accurate or documented
   tolerance), and unsupported profiles fail closed with a typed error.
3. **Malformed-input safety.** A cargo-fuzz target per demuxer, codec
   and the WebVTT parser (M4-15) runs in the existing
   `crates/spiral-fmt/fuzz/` workspace (M4-14 widens its `owns:` if
   needed); malformed, truncated and adversarial streams return errors,
   never panic, abort or allocate past the caps.
4. **Bounded resources.** Container and frame dimensions are checked
   before allocation under the shared pre-allocation gate (16384 pixels
   per side, 16,777,216 total pixels; checked multiplication), decoder
   allocator limits are set from those bounds, decoded media bytes share
   the page's 256 MiB decoded budget, metadata/cue tables and input
   buffers are capped, and per-decode work is bounded so a pathological
   packet cannot stall the renderer or the window.
5. **Documented degradation.** A refused or failed decode yields the
   element's `error` event and poster/fallback, not a renderer crash or
   unbounded retry loop.

## 5. Playback, audio boundary, captions and MSE/EME

### 5.1 Baseline playback (M4-14)

- Elements in the renderer: `<audio>`/`<video>` with `src` and
  `<source>` selection, `poster`, `play()`/`pause()`, `currentTime`,
  `duration`, `volume`, `muted`, `loop`, `ended`/`error`, basic
  keyboard/browser-rendered controls, and source loading through the
  shared loader. Media bytes go through the brokered client under the
  document `Media` CSP kind; the renderer never dials directly.
- Streaming: `SubresourceLoader` gains a media-specific streaming
  fetch that keeps `client.get_streaming_for_kind(url, CspFetchKind::Media)`
  policy semantics but returns a bounded stream rather than a buffered
  body. Limits are per element/stream, not the 2 MiB image cap. The
  initial buffer target is bounded (8 MiB compressed input ahead per
  active stream, 4 MiB metadata/cue tables per media element, at most
  four active media fetches per page); a stream that exceeds its cap
  stalls/refuses the fetch without growing memory. Seeking within
  buffered data is immediate; seeking beyond it reopens the stream and
  discards bounded prefix data (or uses a bounded `Range` request where
  the client exposes one; HTTP partial-content caching is M3-124's
  scope). No whole video is loaded into memory.
- Video compositing: decoded frames pass the shared pre-allocation gate
  and are converted/painted in the renderer into the existing
  `ImageStore`/`DrawImage` replaced-box path (natural size, CSS sizing
  and aspect ratio from the M3-52/Gyre path). At most three decoded
  frames are queued per element; the presented frame is the current
  playback-time frame, not an unbounded frame history. Poster frames
  use the image loader/decoder under `img-src` and the same size gate.
- Audio boundary: audio decoding produces mono/stereo PCM chunks in the
  renderer; a bounded IPC stream carries `(stream_id, sequence,
  sample_offset, sample_rate, channels, f32 samples)` chunks of at most
  64 KiB to the browser process, whose audio service mixes them through
  a browser-owned output backend (`cpal` candidate, injectable
  null/capture backend for tests) to the device rate. At most 250 ms of
  audio is queued ahead per stream; the browser applies backpressure by
  withholding credit and drops/flushes on pause, seek, loop wrap,
  navigation, tab close or renderer death. The renderer has no audio
  device, opens no audio service and gains no sandbox rule. A device
  open failure is a typed browser-side error reported to the shell; the
  video element can continue muted rather than pretending audio works.
  New IPC variants bump `PROTOCOL_VERSION`; framing remains within the
  64 MiB transport cap with media frames far smaller.

### 5.2 Captions (M4-15)

WebVTT parsing lives in `spiral-media` (header, timestamps, cue
settings, voice/style tags with markup treated as text, bounded input
and cue count, malformed files fail closed). `<track>` loads under the
`Media` CSP kind, `currentTime`/seek/cue changes select the active
cues, and cue boxes draw over the video box with a minimal `::cue`
style subset (colour, background, font) plus the TextTrack/Cue JS
subset needed for listing, mode and `cuechange`. Cue text is never
injected as HTML. In-band WebVTT tracks remain M4-15's named leftover
if not delivered there.

### 5.3 MSE and EME/ClearKey (M5-06)

- **MSE:** `MediaSource`/`SourceBuffer` subset for WebM and MP4
  (including fragmented MP4), append/remove/sequence-mode, bounded
  buffered ranges (no whole-stream buffering; bounds and timestamp
  validation are explicit), feeding the same `spiral-media` demux/decode
  and M4-14 display/audio path. Ogg remains HTML-media-only in the
  baseline. MSE state is tied to the document/renderer origin and torn
  down with navigation.
- **EME/ClearKey:** `navigator.requestMediaKeySystemAccess`,
  `MediaKeys`/`MediaKeySession` with the `org.w3.clearkey` key system
  only; strict JSON Web Key licence parsing (`kty: oct`, `kid`, `k`
  base64url, AES-128 key length), `cenc` AES-128-CTR decrypt with
  subsample rules through the vetted RustCrypto crates, keys held in
  memory only, zeroized on close, origin-scoped, never persisted or
  logged. Licence requests are page network egress through the browser
  client under the document's site and Connect/CSP policy (not the agent
  egress ledger); the renderer receives no raw socket or CDM binary.
- **Widevine and other proprietary CDMs:** default **no**. They need a
  separate legal/trust ADR with owner sign-off before any integration;
  until then the key system is refused with `NotSupportedError`, no CDM
  is downloaded or bundled, and ClearKey is the only EME key system.
- **WebCodecs (M5-05):** `VideoDecoder`/`VideoFrame`,
  `AudioDecoder`/`AudioData`, `ImageDecoder` layered on the chosen
  `spiral-media` decoders (and M3-52 image decoders), with honest
  `isConfigSupported`, bounded queues/memory/time, explicit close and no
  device/network reads. Encoders (`VideoEncoder`/`AudioEncoder`/
  `ImageEncoder`) are **not** green-lit here; they would need their own
  encoder/licence ADR, so M5-05 records them as a named gap.
- **WebRTC:** stays ADR-gated; M6-01 evaluates it (including capture
  devices, ICE/STUN/TURN egress and DTLS-SRTP). No capture device is
  exposed to the sandboxed renderer by this ADR, and the fallback is no
  WebRTC.
- **Web Audio / MediaRecorder (M5-15):** Web Audio API PCM rendering and
  `decodeAudioData` reuse M4-14's browser audio output and the chosen
  decoders. Compressed recording (MediaRecorder) needs an encoder;
  because no encoders are green-lit, the recording portion is a named
  no-go/gap in M5-15 rather than a hidden dependency; microphone
  capture remains out of scope until a device-capture permission path
  exists.

## 6. Delivery map and no-go fallbacks

| Green-lit step | Owning task (existing file) |
|---|---|
| `spiral-media` demux/decode core, bounded streaming fetch, `<audio>`/`<video>`, browser audio sink, poster and basic controls, video compositing | M4-14 (`tasks/M4-14-audio-video-playback.md`) |
| WebVTT parser, `<track>` loading, cue layout/paint and TextTrack subset | M4-15 (`tasks/M4-15-webvtt-captions.md`) |
| WebCodecs decoder/frame/ImageDecoder subset and Canvas/media bridge | M5-05 (`tasks/M5-05-webcodecs.md`) |
| MSE and ClearKey EME subset, licence egress, decryption | M5-06 (`tasks/M5-06-mse-eme-clearkey.md`) |
| Web Audio API, `decodeAudioData`, and the MediaRecorder gap boundary | M5-15 (`tasks/M5-15-web-audio-mediarecorder.md`) |
| WebRTC evaluation and ADR gate | M6-01 (`tasks/M6-01-webrtc-evaluation-adr.md`) |
| AV2/VVC watch | M6-07 (`tasks/M6-07-next-gen-video-codecs-evaluation.md`) |

Recorded no-go fallbacks (no separate task until their trigger fires):
H.264/AAC/HEVC ship off behind a future recorded licence decision;
Widevine/proprietary CDMs stay off behind a future legal/trust ADR;
compressed encoders stay off behind a future encoder ADR; hardware
decode and platform media frameworks stay off; WebRTC stays off until
M6-01 green-lights it; no in-band WebVTT tracks outside M4-15's named
gap. Every proved step above has behavioural acceptance in its task
file; this evaluation task makes no runtime code reachable.