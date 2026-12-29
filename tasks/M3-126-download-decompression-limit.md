---
id: M3-126
title: Downloads should not inherit the decompressed-size cap
status: todo
branch:
agent:
depends_on:
  - M3-62
owns:
  - crates/spiral-browser/
  - tasks/M3-126-download-decompression-limit.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser download"
  - "just check"
---

# M3-126 — Downloads and the decompressed-size cap

Recorded by M3-62 (ADR 0052 decision 2). The client-wide
decompressed-size cap (default 64 MiB) exists to stop a
zip bomb filling parser memory on buffered/navigation
paths. The downloads path in `crates/spiral-browser`
streams to disk chunk by chunk, so memory is not at risk
there — but it goes through the same `Client`, so a
legitimate download larger than the cap served with
`Content-Encoding` now fails mid-transfer where it
succeeded before M3-62.

## Goal

1. The download path opts out of (or raises) the cap:
   `Client::set_max_decompressed_bytes(0)` on the download
   client, or a per-fetch equivalent if the client shape
   at the time offers one — downloads stream to disk and
   their own size handling stays as-is. Navigations,
   subresources and page fetches keep the default cap.
2. Hermetic proof: a download-shaped streaming fetch of a
   gzip body larger than a deliberately tiny client cap
   succeeds through the download wiring and fails without
   the opt-out.

## Reachability

`crates/spiral-browser/src/downloads.rs` streaming fetch
through `spiral-network::Client`. Until this lands,
encoded downloads over the client's decompressed cap
fail; identity downloads are unaffected.

## Result

_Not started._
