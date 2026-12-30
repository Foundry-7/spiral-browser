---
id: M4-04
title: Favicons — icon discovery, ICO decoding and tab/window chrome
status: todo
branch:
agent:
depends_on:
  - M3-52
owns:
  - crates/spiral-core/src/lib.rs
  - crates/spiral-imagedecoder/
  - crates/spiral-browser/src/bin/spiral-renderer.rs
  - crates/spiral-browser/src/window.rs
  - crates/spiral-browser/tests/favicons.rs
  - tasks/M4-04-favicons.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-imagedecoder ico"
  - "cargo test -p spiral-browser --test favicons"
  - "just check"
---
# M4-04 — Favicons

## Goal

1. Discover `<link rel="icon">`/`shortcut icon`/`apple-touch-icon` candidates
   from the committed document and fall back to `/favicon.ico`; select by
   type/size honestly and ignore malformed links.
2. Decode ICO/CUR multi-size containers (choose the nearest size) and PNG/SVG
   favicons through the vetted M3-52 decoder path; bounds and decoded-byte
   limits apply before allocation and the icon becomes a display-ready bitmap.
3. Show the selected icon on the window/tab chrome with the page/tab state;
   cancelled or failed navigation leaves the previous committed tab state as
   it was; icon bytes are cached in memory per page entry, not persisted.
4. Fetching is the browser's responsibility under the page's site and CSP
   `img-src`/`default-src` policy through the broker/egress path; a page URL
   never reaches a raw socket.

## Integration sketch

Renderer reports candidate icon URLs/types/sizes from the parsed document
(with the committed frame); the browser fetches through its `spiral-network`
client/broker under the document site and records the icon on the tab. If
navigation-result IPC changes, bump `PROTOCOL_VERSION`; payload caps and
sandbox rules stay unchanged. `spiral-imagedecoder::decode_ico` validates
container counts before allocation.

## Reachability

`main.rs --window` → `ShellApp::navigate_to` → renderer `<link rel=icon>`
discovery → browser fetch/CSP → `decode_ico`/PNG/SVG decode → window title
strip. Prove with `favicons.rs`: link discovery, `/favicon.ico` fallback,
multi-size ICO selection, CSP refusal, failed-icon non-crash.

## Result

_Not started._
