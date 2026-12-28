---
id: M3-103
title: Page fetch depth — Request, streaming bodies, modes, credentials
status: todo
branch:
agent:
depends_on:
  - M3-90
owns:
  - crates/spiral-vortex/
  - crates/spiral-network/
  - crates/spiral-browser/src/bin/spiral-renderer.rs
  - crates/spiral-browser/tests/page_fetch_connect.rs
  - tasks/M3-103-page-fetch-depth.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test page_fetch_connect"
  - "cargo test -p spiral-network --test cors_preflight"
  - "just check"
---

# M3-103 — Page fetch depth

M3-90 shipped the minimal spec-shaped `fetch()` surface
(buffered bodies, `cors` mode, follow redirects) and
recorded its subset gaps by name in
`crates/spiral-vortex/src/builtins/fetch.rs`. This task
owns the depth items behind those refusals:

1. A `Request` constructor (and `fetch(request)` reuse of
   a constructed request's url/method/headers/body).
2. Non-string body types: `URLSearchParams`, `FormData`,
   `Blob` (as far as those surfaces exist), and
   `ArrayBuffer`/typed-array bodies once the engine has
   them.
3. Modes and redirects beyond the subset: `no-cors`
   opaque responses, `manual`/`error` redirect modes,
   and `data:` URL fetches.
4. Exact `credentials` modes (`omit` sends no cookies and
   preflights uncredentialed; `same-origin` withholds
   cross-origin cookies) instead of the M3-47 jar model,
   plus the `Access-Control-Expose-Headers: *`
   credential rule in the renderer's exposure filter.
5. `AbortSignal` support once the engine has
   `AbortController`.
6. Streamed response bodies (`ReadableStream` reader)
   instead of whole-body buffering — likely needs the
   client's streaming engine under a `Connect` kind
   override rather than the buffered engine.

## Reachability

`main.rs --window` → page `fetch()` in the renderer →
renderer `spiral-network` client under the installed
`Connect` context → Promise settlement in the renderer,
covered by `page_fetch_connect.rs` through the
user-driven window path.

## Result

_Not started._
