---
id: M3-66
title: Start cross-site redirect hops in the destination renderer
status: blocked
branch:
agent:
depends_on:
  - M3-56
owns:
  - crates/spiral-network/src/lib.rs
  - crates/spiral-core/src/lib.rs
  - crates/spiral-browser/src/broker.rs
  - crates/spiral-browser/src/renderer_host.rs
  - crates/spiral-browser/src/bin/spiral-renderer.rs
  - crates/spiral-browser/tests/cookie_store.rs
  - tasks/M3-66-cross-site-redirect-renderer.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test cookie_store"
  - "cargo test -p spiral-browser --test renderer_broker"
  - "just check"
---

# M3-66 — Start cross-site redirect hops in the destination renderer

**Superseded 2026-12-24 (orchestrator glue):** folded into M3-37,
which now depends on M3-56 as well as M3-34, owns the union of
both tasks' paths, and carries this task's cookie/initiator
goals (4–6) alongside M3-37's process-isolation and permission
goals. Do not dispatch M3-66. One recorded resolution: an
http→https same-host upgrade — which this task's goal 3 allowed
to keep following in-client — is a schemeful site change and
swaps renderer under M3-37 goal 3. The analysis below remains
the record of why granting rights by dialled host was rejected.

Found in M3-56 review round 3. M3-56 fails closed on
cross-site redirects: a redirect hop's site is neither
the renderer's spawn site nor the browser-recorded
navigation target, so the broker sends it no first-party
cookies and stores its `Set-Cookie` values partitioned
where no first-party visit can see them. That breaks
identity-provider sign-in flows whose intermediate hop
sets or reads its own cookies, and leaves redirected
documents running in the origin site's renderer.
Granting rights by dialled host instead was rejected in
review: the renderer chooses its dials, so a fabricated
"redirect hop" dial is indistinguishable from a real
one and would hand a compromised renderer every site's
session cookies. M3-56 round 4 already makes the
client's SameSite/partitioned verdicts narrow the
broker's answers, so an honest redirected document is
judged correctly; what remains is a compromised
origin-process renderer lying about its document
context, plus the lost intermediate-hop cookies
above.

## Goal

1. When a brokered navigation client meets a cross-site
   redirect, it stops following the redirect itself:
   the hop's cookies are stored first-party for the
   redirecting site, and the redirect target (URL plus
   the redirecting hop's URL as initiator) returns to
   the browser over IPC.
2. The browser starts the target as a navigation in the
   destination site's renderer (spawn/target records
   therefore name the destination, and the recorded
   initiator makes SameSite judge the hop as arriving
   from the redirecting site).
3. Same-site redirects (including the same-host
   http→https upgrade M3-56 already allows) keep
   following inside the client unchanged. Downloads,
   which run in the browser process against the local
   store, are unaffected.
4. Redirect-loop and hop-count limits still apply
   across renderer moves cumulatively.

## Integration sketch

Renderer navigation client hop → cross-site 3xx →
stop, store hop cookies via broker (spawn-site key),
report `(target, redirecting URL)` to the browser →
`RendererHost` ensures the destination renderer and
sends `Navigate` with the redirecting site recorded as
initiator → destination renderer requests the target
first-party. Trust boundary: the reported target is a
renderer claim, but it only ever navigates the
destination's own renderer, whose spawn/target records
are browser-derived from that URL; a forged report can
at worst make the browser navigate the destination
renderer to the claimed URL, never read another site's
cookies. Boundary crossed: renderer → browser IPC
(`RequestNavigate`-shaped message), then browser →
destination renderer navigation.

## Reachability

`main.rs --window` → navigation in renderer A →
cross-site 3xx → browser → navigation in renderer B.
`cookie_store.rs` covers: identity-hop cookie survives
the chain, `Strict` destination cookies withheld on
arrival from the redirecting site where SameSite
requires, and a forged redirect report still cannot
read a third site's cookies.

## Result

_Not started._
