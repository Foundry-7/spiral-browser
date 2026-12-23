# ADR 0046 — Cookies live in the browser process

- **Date:** 2026-12-23
- **Status:** Accepted (implemented on branch `task/M3-56` for owner review; not yet merged)
- **Task:** M3-56
- **Builds on:** ADR 0039 (renderer socket broker),
  M3-34 (brokered dialling and purposes), M3-49
  (navigation initiator recorded browser-side), M2-10/M2-09
  (partitioned cookie jar and storage keys)

## Context

Each renderer session made its own `Client` with its own
cookie jar. Cookies died with the browser, never crossed
between a site's per-host renderer processes (so sign-in
through another host of the same site could not work),
and `HttpOnly` values sat in the memory of the process
running the page's scripts. The browser's own download
client had an empty jar, so files behind a sign-in
failed to save (found in M3-59).

## Decision

1. **One store per profile, in the browser process.**
   `CookieJar` (storage, partitioning and sending rules
   unchanged, package `spiral-network`) is owned by a
   `CookieStore` the browser creates per profile and
   shares: persistent profiles snapshot it to
   `cookies.bin` in the profile directory (atomic
   rename on every accepted store batch; corrupt or
   unreadable snapshots are discarded with a warning, as
   history does); `--ephemeral` profiles keep it in
   memory only. The type is shaped with later workspaces
   (feature map §3) in mind — several stores per profile
   can coexist — but only the one user store and one
   agent store are built here.
2. **Renderers ask; the browser decides.** The client
   reaches cookies through the `CookieStore` trait
   (async, because the renderer's implementation talks to
   the broker). In the renderer that implementation sends
   `CookieQuery`/`CookieStore` on the existing broker
   channel. The browser recomputes the storage key and
   sending context from its own records — the site this
   renderer process was spawned for, the per-tab
   navigation initiator and target it recorded when it
   granted the navigation (M3-49), and every origin
   (scheme, host, port — protocol v8, round 2) it
   actually dialled for that tab — never from the
   renderer's claims alone. First-party treatment is
   bound to those records: a top-level query answers
   first-party only for the spawn site, the recorded
   navigation target's site, or a hop of the navigation
   chain the browser dialled after anchoring on that
   target (redirects and scheme upgrades included; the
   client dials before it asks, so the hop is recorded
   first), and a navigation store lands first-party
   only for those sites. Cross-site subresource queries
   get a partitioned key under the *current document's*
   site — the chain's most recent hop — not the spawn
   site, so a document that arrived by cross-site
   redirect cannot reach the origin's Strict cookies.
   `Set-Cookie` storage is bound to the set of origins
   the browser dialled for the tab (pooling may reuse a
   connection after interleaved dials): a renderer
   cannot plant cookies for origins never dialled, and
   a lone navigation dial that never anchored the chain
   cannot plant first-party cookies either — those
   partition instead. Cookie exchanges run cancel-safe
   in their own tasks like connects, so a caller timeout
   cannot desync the broker channel. A query or store
   from a tab this renderer does not serve is refused
   (empty header / ignored store), fail-closed.
3. **`HttpOnly` custody.** While the renderer writes TLS
   and HTTP itself (ADR 0039), `HttpOnly` values pass
   through renderer memory transiently as header text —
   that is unavoidable without making the browser a
   terminating proxy, which this ADR rejects. What the
   boundary guarantees: they are never stored in the
   renderer (the jar lives in the browser), never
   script-visible (Vortex has no `document.cookie`
   binding and the jar's script-visible listing excludes
   them), and responses return `Set-Cookie` to the
   browser-only store. Moving request-writing into the
   browser is the recorded alternative if that changes.
4. **Agent sessions get their own store.** Memory-only,
   separate from the user's, used by agent renderers and
   agent downloads alike. Nothing an agent-driven page
   sets can appear in the user's jar, and vice versa.
5. **Downloads send the page's cookies.** The download
   clients share the same stores (user downloads the
   user store, agent downloads the agent store) and run
   under a document security context for the page the
   download was offered from, so partitioning and
   SameSite judge the download as the page's own request.

## Consequences

- Sign-in survives restarts (persistent profiles) and
  works across a site's hosts and ports, because every
  renderer for the site mediates through the one store.
- Every request now costs one broker round-trip for its
  `Cookie` header and one for its `Set-Cookie` storage;
  both ride the existing serialised broker channel, so
  no new connections or processes appear.
- The renderer's claimed `top_level`/`method_is_get`
  inputs select which browser-side rule applies, but
  the identities they range over (spawn site, recorded
  initiator and target, dialled host) are browser
  records, so a lying claim cannot widen release to a
  site the browser never recorded for the tab.
- WebSocket cookie sending is unchanged by this task
  (the ws path does not attach cookies today).

## Wiring

M3-56 (`spiral_network::CookieStore`, broker cookie
messages in `spiral-core`, the persistent store in
`spiral-browser`, renderer/download client wiring).
