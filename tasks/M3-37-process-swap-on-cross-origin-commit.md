---
id: M3-37
title: Swap renderer process on a cross-origin redirect
status: claimed
branch: task/M3-37
agent: antigravity-cli/gemini-4-hydrogen-medium
depends_on:
  - M3-34
  - M3-56
  - M3-60
owns:
  - crates/spiral-browser/src/renderer_host.rs
  - crates/spiral-browser/src/broker.rs
  - crates/spiral-browser/src/local_network.rs
  - crates/spiral-browser/src/bin/spiral-renderer.rs
  - crates/spiral-browser/src/window.rs
  - crates/spiral-browser/src/mcp.rs
  - crates/spiral-browser/src/event_loop.rs
  - crates/spiral-browser/tests/renderer_process_swap.rs
  - crates/spiral-browser/tests/cookie_store.rs
  - crates/spiral-browser/tests/renderer_broker.rs
  - crates/spiral-core/src/lib.rs
  - crates/spiral-network/src/lib.rs
  - docs/product-feature-map.md
  - tasks/M3-37-process-swap-on-cross-origin-commit.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test renderer_process_swap"
  - "cargo test -p spiral-browser --test cookie_store"
  - "cargo test -p spiral-browser --test renderer_broker"
  - "just check"
---

# M3-37 — Swap renderer process on a cross-origin redirect

A renderer is chosen from the URL a navigation starts with. If the
server redirects to another origin, that origin's document runs in
the first site's process. This weakens site isolation, and M3-34
therefore refuses Local Network Access permissions there. M3-56
fails closed on the same hops for cookies: a redirect hop's site is
neither the renderer's spawn site nor the browser-recorded
navigation target, so the broker sends it no first-party cookies
and stores its `Set-Cookie` values partitioned where no first-party
visit can see them — breaking identity-provider sign-in flows whose
intermediate hop sets or reads its own cookies. Granting rights by
dialled host was rejected in M3-56 review: the renderer chooses its
dials, so a fabricated "redirect hop" dial is indistinguishable
from a real one and would hand a compromised renderer every site's
session cookies. M3-66 specified this same mechanism from the
cookie side; it is folded into this task (see M3-66's superseded
banner) so the swap lands once, correctly for both process
isolation and cookies.

## Goal

1. A navigation whose redirect leaves the renderer's site commits in
   the destination site's renderer. The first renderer never receives
   the destination's response body.
2. The destination document can then use its own site's permissions.
3. An `http` → `https` upgrade on one host also ends in the `https`
   site's renderer. This is a schemeful site change, so it swaps
   process like any cross-site hop; it is not followed in-client.
4. When a brokered navigation client meets a cross-site redirect,
   it stops following the redirect itself: the hop's cookies are
   stored first-party for the redirecting site, and the redirect
   target (URL plus the redirecting hop's URL as initiator)
   returns to the browser over IPC.
5. The browser starts the target as a navigation in the
   destination site's renderer (spawn/target records therefore
   name the destination, and the recorded initiator makes
   SameSite judge the hop as arriving from the redirecting site).
6. Same-site redirects keep following inside the client unchanged.
   Downloads, which run in the browser process against the local
   store, are unaffected. Redirect-loop and hop-count limits
   still apply across renderer moves cumulatively.

## Integration sketch

Renderer navigation client hop → cross-site 3xx → stop, store hop
cookies via broker (spawn-site key), report `(target,
redirecting URL)` to the browser → browser checks it,
`RendererHost` ensures the destination renderer and sends
`Navigate` with the redirecting site recorded as initiator →
destination renderer requests the target first-party, under its
own site's permissions. The browser loops that receive the report
are `window.rs` (`drive_navigation`/click/form), `mcp.rs`
(`drive_to_report` for agent sessions), and the exhaustive
`RendererToBrowser` match in `event_loop.rs`, which needs an arm
for the new variant — all three are in `owns:` for exactly this.
The redirect limit is counted in the
browser, across processes. Trust boundary: the reported target is
a renderer claim, but it only ever navigates the destination's
own renderer, whose spawn/target records are browser-derived
from that URL; a forged report can at worst make the browser
navigate the destination renderer to the claimed URL, never
read another site's cookies. Boundary crossed: renderer →
browser IPC (`RequestNavigate`-shaped message), then browser →
destination renderer navigation.

## Reachability

`main.rs --window` → `ShellApp::navigate_to` → `RendererHost`, on
any cross-origin redirect. `cookie_store.rs` covers: identity-hop
cookie survives the chain, `Strict` destination cookies withheld
on arrival from the redirecting site where SameSite requires,
and a forged redirect report still cannot read a third site's
cookies. `renderer_process_swap.rs` covers: the destination
document commits in its own site's renderer (and the first
renderer never receives its body), the destination's permissions
apply, and an http→https upgrade ends in the https site's
renderer.

## Result

_Not started._
