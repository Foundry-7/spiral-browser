---
id: M4-32
title: Blob, File, Streams and URL object APIs
status: todo
branch:
agent:
depends_on:
  - M3-103
  - M3-45
owns:
  - crates/spiral-vortex/
  - crates/spiral-browser/src/bin/spiral-renderer.rs
  - crates/spiral-browser/tests/page_web_apis.rs
  - tasks/M4-32-blob-file-streams-url-apis.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-vortex blob"
  - "cargo test -p spiral-browser --test page_web_apis blob"
  - "just check"
---

# M4-32 — Blob, File, Streams and URL object APIs

## Goal

1. Binary/data APIs used by modern sites: `Blob` (slice/type/text/arrayBuffer/stream), `File`/`FileList`, `FileReader` events, `URL.createObjectURL`/`revokeObjectURL` for blobs and media/images, and `FormData`/`Blob` integration with fetch/forms.
2. Streams (Baseline 2026 readable byte streams): `ReadableStream`/`WritableStream`/`TransformStream`, controllers/backpressure/tee/pipeTo, `ReadableByteStreamController`, async iteration; `AbortSignal` integration and bounded queue sizes.
3. `atob`/`btoa`/`TextEncoder`/`TextDecoder` extensions, `DataView`/`ArrayBuffer`/TypedArray interop via M3-83, `structuredClone` with transfer lists, and `MessageChannel` port transfer hooks shared with M4-28.
4. Prove blob URLs load in `<img>`/fetch, streams upload/download with backpressure, and FileReader/FormData work in `page_web_apis.rs` and Vortex `blob` tests.

## Reachability

Vortex built-ins (Blob/File/Streams) ↔ renderer host for blob store/object URLs and loader fetch; no network or file read beyond the document policies. Prove with named tests.

## Result

_Not started._
