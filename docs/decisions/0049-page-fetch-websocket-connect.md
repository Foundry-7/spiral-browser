# ADR 0049 — Page fetch and WebSocket through the renderer Connect context

- **Date:** 2026-12-29
- **Status:** Accepted (implemented on branch `task/M3-90` for owner review; not yet merged)
- **Task:** M3-90
- **Builds on:** ADR 0039 (renderer socket broker), ADR 0041
  (page script execution in the renderer), ADR 0043
  (networking completion 2: CORS preflight, `ws` HSTS
  upgrade), ADR 0044 (per-fetch CSP kind through the client)

## Context

M3-47 shipped the client-side CORS/HSTS wire surfaces
(preflight cache, actual-request `Origin`, actual-response
check, WebSocket `Origin` and `wss` STS recording) but
recorded them unreachable from the binary: no production
path installed a `Connect` security context, the binary
had no `connect_websocket` caller, and Vortex had no page
`fetch()` or `WebSocket` global at all. The integration
sketch in M3-90 fixes the shape: the JS surface lives in
the renderer, runs under a `Connect` context derived
renderer-side from the document (the browser records URLs
and dial state for confinement; it never sees response
headers), and crosses no new IPC boundary — bodies and
events stay in the renderer, which still never dials or
resolves directly.

Vortex is a synchronous tree-walking interpreter with no
network runtime, while page scripts run inside the
renderer's async navigation. Any bridge must therefore
decide where the asynchronous work happens without
blocking the interpreter thread on a nested runtime.

## Decision

1. **A host queue, drained by the renderer.** The page
   builtins (`fetch`, `WebSocket`, `Response`, `Headers`)
   are installed per page realm by
   `Vortex::attach_page_network` — the same shape as the
   live DOM's `attach_page_dom`, since the natives need
   the queue, not because the globals are page-specific.
   `fetch()` validates and normalises the request
   (forbidden headers filtered, forbidden methods and
   GET/HEAD bodies rejected by name, `mode`/`redirect`/
   `signal` subset gates refused by name), enqueues it
   with the returned Promise's resolving functions, and
   returns the pending Promise. The `WebSocket`
   constructor enqueues a dial; `send`/`close`/
   `addEventListener` enqueue operations and registrations
   against the socket id carried in the object's internal
   slot.
2. **The renderer drains at stage boundaries.** After
   each script, after lifecycle dispatch, and on every
   retained-loop pump, the renderer executes queued
   fetches through its existing brokered client, settles
   the stored resolving functions (a `Response` built
   through `Vortex::create_fetch_response`, or a
   `TypeError` rejection), pumps microtasks so `.then`
   chains and handlers that queue further work run, and
   repeats within a bounded round count. WebSocket
   reader halves run on spawned tasks forwarding to one
   channel the drain consumes; writer halves stay with
   the host, so receiving is never cancelled mid-frame
   behind a send, and ping/close replies are written by
   the host exactly once.
3. **One `Connect` context, derived renderer-side.** Each
   drain batch clones the installed document context,
   swaps `fetch_kind` to `Connect` (the same swap shape
   form submission uses for `Form`), and restores it
   afterwards; with no document context a bare document
   context over the document URL is synthesised. The
   existing per-hop machinery then applies unchanged:
   CSP `connect-src`, mixed content, referrer shaping,
   partitioning, preflight (now naming caller headers),
   actual-request `Origin`, actual-response CORS check,
   redirect taint, and — through `connect_websocket` —
   the handshake `Origin` and `wss` STS recording. The
   browser process is untouched: no IPC shape changes,
   no bodies or headers transit it.
4. **Header exposure is filtered where the response is
   consumed.** The renderer builds the script-visible
   header list: `set-cookie`/`set-cookie2` never, and for
   cross-origin responses only safelisted response
   headers plus `Access-Control-Expose-Headers` names
   (`*` exposes all non-cookie headers in this subset).
5. **The network surface grows by need only.** Two
   additions to `spiral-network`: `request_with_headers`
   (caller headers into preflight planning, the cache
   key, and every actual hop; first `content-type` entry
   becomes the hop `Content-Type`), `HttpResponse`
   gaining the final URL after redirects, and a split
   WebSocket (`WebSocketReader`/`WebSocketWriter`) for
   decision 2. Everything else is the M3-47 machinery
   reached for the first time from the binary.

## Consequences

- A page script's cross-origin `fetch()` preflights,
  sends the document `Origin`, and is refused when the
  actual response carries no grant — through the
  windowed shell against loopback origins
  (`page_fetch_connect.rs`), with the presented frame
  showing the consumed body and exposed headers.
- A page `WebSocket` dials through the broker like every
  renderer connection, sends `Origin`, fires
  open/message/error/close, and its `wss` handshake STS
  recording (M3-47) is reachable from the binary for the
  first time; recording itself remains covered by
  `spiral-network`'s TLS tests, since a windowed test
  server cannot present a certificate the renderer's
  webpki roots trust.
- Documented subset gaps are refused by name, never
  faked: buffered bodies only, no `Request` constructor,
  `FormData`/`Blob` bodies, non-`cors` modes, `data:`
  fetch, AbortSignal (M3-103); WebSocket subprotocol
  negotiation, `Blob`/`ArrayBuffer` payloads (M3-104).

## Alternatives rejected

- **Blocking the interpreter on the async client** (a
  helper thread with its own runtime per fetch): fetch
  would resolve synchronously inside script execution,
  which misorders every `.then` relative to real event
  loop timing and hides backpressure; the queue keeps
  Promise semantics honest at stage boundaries.
- **A new IPC message carrying fetch requests to the
  browser**: the browser would see bodies and headers it
  has no policy reason to see, contradicting the M3-90
  sketch boundary; the broker already confines dialling.
- **Validating `Origin`/preflight in Vortex**: policy
  data (document headers, HSTS, preflight cache) lives
  in the client; duplicating it JS-side would fork the
  security surface M3-47 built.

## Wiring

Implemented by **M3-90** (`crates/spiral-vortex/src/
builtins/fetch.rs`, the queue drain and socket host in
`crates/spiral-browser/src/bin/spiral-renderer.rs`, the
`request_with_headers`/final-URL/WebSocket-split surface
in `crates/spiral-network/`; integration test
`crates/spiral-browser/tests/page_fetch_connect.rs`).
Open depth is M3-103 (fetch) and M3-104 (WebSocket).
