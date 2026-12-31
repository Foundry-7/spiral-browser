---
id: M4-31
title: Streaming fetch uploads, FormData, Range and EventSource
status: todo
branch:
agent:
depends_on:
  - M3-103
owns:
  - crates/spiral-vortex/
  - crates/spiral-network/
  - crates/spiral-browser/src/bin/spiral-renderer.rs
  - crates/spiral-browser/tests/page_fetch_connect.rs
  - tasks/M4-31-streaming-fetch-uploads-formdata-range-sse.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test page_fetch_connect upload"
  - "cargo test -p spiral-browser --test page_fetch_connect eventsource"
  - "just check"
---

# M4-31 — Streaming fetch uploads, FormData, Range and EventSource

## Goal

1. Interop 2026 fetch coverage: `ReadableStream` request bodies (streaming uploads), `FormData`/multipart encoding, request/response MIME types, `Range` header and 206/Content-Range response handling, `Request`/`Response` cloning and body consumption rules.
2. `EventSource` (Server-Sent Events) with reconnection/`Last-Event-ID`, event types and `text/event-stream` parsing, routed through the document's Connect policy/CORS and broker like fetch; bounded line/event sizes and abort/close.
3. `AbortController`/`AbortSignal` integration across fetch, uploads, streams and EventSource (no leaked connections after abort); upload size/time budgets share the page loader budget.
4. Prove streaming upload chunk timing, multipart payloads, Range responses, SSE reconnect and abort cleanup through `page_fetch_connect.rs`.

## Integration sketch

Renderer fetch/EventSource → host fetch queue under the document SecurityContext → broker fetch with streaming request/response bodies over IPC (bounded chunks, backpressure). Any new IPC message bumps `PROTOCOL_VERSION`; no direct network from the renderer.

## Reachability

Renderer page script `fetch()`/`new EventSource()` → host queue → brokered network → response/events back to Vortex. Prove with `page_fetch_connect` loopback tests.

## Result

_Not started._
