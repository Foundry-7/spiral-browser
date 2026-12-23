---
id: M3-56
title: Keep cookies in the browser process and across restarts
status: done
branch: task/M3-56
agent: opencode/muse-ember-1.1
depends_on:
  - M3-34
  - M3-49
owns:
  - crates/spiral-network/
  - crates/spiral-browser/src/
  - crates/spiral-browser/tests/cookie_store.rs
  - crates/spiral-core/src/lib.rs
  - docs/decisions/
  - SECURITY.md
  - tasks/M3-56-browser-owned-cookies.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test cookie_store"
  - "just check"
---

# M3-56 — Keep cookies in the browser process and across restarts

Found in the 2026-12-23 plan check, by reading the code. Each renderer
session makes its own `Client` with its own cookie jar:

- Cookies are lost when the browser closes.
- Renderers are per scheme, host and port, so a `Domain=example.com`
  cookie set by `accounts.example.com` never reaches
  `www.example.com`. Signing in through another host cannot work.
- `HttpOnly` cookies sit in the memory of the process that runs the
  page's scripts.

## Goal

1. One cookie store per profile, in the browser process, saved to disk.
   `--ephemeral` keeps it in memory only. The ADR leaves room for
   several stores in one profile, for later workspaces (feature map
   §3), without building them.
2. A renderer gets only the cookies its request may carry, and can set
   cookies only for its own site.
3. `HttpOnly` cookies are never readable by page script. The ADR says
   whether the renderer process may hold them at all, since it writes
   the HTTP request today.
4. Agent sessions keep their own store, separate from the user's.
5. `SECURITY.md` says what is and isn't protected.
6. A download sends the cookies the page's own request would. The
   browser's download client has an empty jar today, so a file behind a
   sign-in fails to save (found in M3-59).

## Integration sketch

Renderer request → browser process attaches or returns cookies for that
renderer's site → request. Boundary: renderer ↔ browser. The browser
uses its own record of the renderer's site and of the starting page
(M3-49), never the renderer's word. ADR first.

## Reachability

`main.rs --window` → any navigation. `cookie_store.rs` signs in on one
host, reads the cookie on another host of the same site and after a
restart, and shows another site's renderer cannot get it.

## Result

Done (ADR 0046). One cookie store per profile now lives
in the browser process (`PersistentCookieStore`,
`cookies.bin` in the profile directory, atomic
rename on every accepted store batch; `--ephemeral`
keeps it in memory only). Renderers mediate every lookup
and store through the broker: the client reaches cookies
via the new async `CookieStore` trait in
`spiral-network`, and the renderer's implementation asks
the browser over the existing broker channel
(`CookieQuery`/`CookieStore` in `spiral-core`). The
browser recomputes the storage key and SameSite context
from its own records — spawn site, recorded navigation
initiator, and the purpose/host of the connection it
actually dialled for that tab — so a renderer cannot
fetch another site's cookies by claiming a URL, and
`Set-Cookie` only lands for the host the browser
connected. `HttpOnly` values transit the renderer only
as header text for the request it writes (ADR 0046
decision 3); they are never stored there and page script
has no cookie API to read them. Agent sessions get a
separate memory-only store (configurable via
`AgentRendererConfig::cookie_store`), and downloads
share the user/agent stores respectively under a
document context for the offering page, so a file behind
sign-in saves with the page's cookies (goal 6).

One pre-existing jar flaw surfaced by the reachability
test and fixed here: first-party partitions were keyed
by the full origin (incl. port), so `Domain=` cookies
could not cross ports or hosts of the same site. Jar
partitions are now normalised to site level (first-party
by registrable domain; CHIPS by site pair), with
per-cookie domain/host-only rules unchanged.

Review round 1 (cross-vendor) tightened the binding the
first version only claimed: first-party answers and
stores are now bound to the navigation target the
browser recorded for the tab (`NavigationGrants`
target, alongside the initiator it already recorded),
not just the spawn site and last dial — a renderer for
one site can no longer claim another site's top-level
cookies, nor plant first-party cookies for a site the
browser never navigated the tab to (they partition
instead). Broker unit tests cover both attacks and the
legitimate recorded-target paths. The same round
bounded snapshot timestamps to the year-9999 range so a
crafted snapshot discards instead of overflowing on
narrow platforms, renamed the snapshot `cookies.bin`
(the format is hand-rolled, not postcard), and dropped
the dead renderer-supplied `form` claim from
`SendContext` and the broker protocol.

Review round 2 (cross-vendor) fixed three more edges
the first rounds missed: `Set-Cookie` binding is now
the set of origins dialled per tab (a pooled connection
reused after an interleaved dial no longer strands its
cookies); cookie exchanges are cancel-safe spawned
tasks like connects (a subresource-budget timeout can
no longer desync the broker channel); and downloads
re-fetch under the offering page's context, with
snapshot writes locked and owner-only (0600, created
that way, off the async task). Broker connects now
name the scheme (protocol v8, round 2) so dial records
carry origins.

Review round 3 (cross-vendor) then removed the
dial-derived first-party rights round 2 had added:
the renderer chooses its dials, so an anchored-chain
"redirect hop" dial is indistinguishable from a
fabricated one — a compromised renderer could
bootstrap any site's first-party read/plant rights
with one extra dial. First-party answers and stores
therefore come only from records predating any
renderer claim (spawn site, recorded target) plus one
narrow explicit rule (same-host http→https upgrade);
cross-site redirect hops fail closed (partitioned,
invisible first-party) and the renderer-move design
that fixes them properly is ticketed → M3-66. Dial
records now only choose partition tops and gate
whether a store is accepted at all, and a tab's record
is dropped when its grants are revoked.

Review round 4 (cross-vendor) closed the remaining
honest-renderer hole: a document that arrived by
cross-site redirect still runs in the origin site's
renderer, and its subresources back to the origin
were answered first-party from the spawn record
alone, leaking `Strict`/`Lax`/`HttpOnly` cookies the
client had correctly judged partitioned/cross-site.
The client's SameSite verdict and partitioned-key
claim now travel in `CookieQuery`/`CookieStore`
(protocol v8, still unmerged) and may only narrow:
the broker ANDs verdicts and treats a partitioned
claim as a first-party veto on both paths. Residual,
recorded in ADR 0046/SECURITY.md: a compromised
renderer in the origin's process can still lie about
its document context until M3-66 moves the document.
Downloads re-fetch under a navigation-shaped context
initiated by the offering page, so the file fetch is
not mixed-content-blocked or referrer-tagged.

Commands run (in this worktree, macOS):

- `cargo test -p spiral-browser --test cookie_store` —
  8 passed: sign-in cookie crosses ports (different
  renderer processes) and survives a restart on a
  persistent profile, ephemeral starts empty and writes
  no file; another site's renderer gets nothing;
  `HttpOnly` rides the wire but is not script-readable;
  downloads send the page's cookies (401 without, saved
  file bytes with); an agent session's cookie never
  appears in the user's store; a cross-host redirect
  chain keeps the return-to-spawn hop's cookie while
  the identity hop's fails closed; a cross-site
  redirect hop receives none of the destination's
  cookies; a rotated cookie over a pooled keep-alive
  connection (after an interleaved second-host dial)
  is stored; a `Strict` cookie is withheld (server
  log proves no `Cookie` header) from a stylesheet
  loaded by a cross-site-redirected document.
- `cargo test -p spiral-network` — all suites pass
  (trait refactor: async prepare/store paths, snapshot
  round-trip unit test in `cookies.rs`).
- `cargo test -p spiral-browser --lib broker::tests` —
  9 passed, including the review-round binding tests
  (cross-site top-level claim gets nothing; unanchored
  navigation store partitions, recorded-target store
  lands first-party; a dialled second site gets no
  first-party rights; scheme upgrade kept, downgrade
  refused; pooled reuse binds to any earlier dial;
  renderer claims only narrow).
- `cargo test -p spiral-browser --test renderer_broker` —
  10 passed, including an abandoned cookie query not
  disturbing the next connect.
- `just check` — ALL GREEN (fmt, clippy `-D warnings`,
  workspace tests, build, orphan-exports, doc-drift),
  re-run after the doc updates below.

Leftovers (each names its owner):

- WebSocket cookie sending remains absent (the ws dial
  path attaches no cookies today, as before) → M3-45
  (page fetch/WebSocket depth in the renderer).
- `document.cookie` script API does not exist in Vortex
  yet; when it lands it must read through the same
  browser mediation (script-visible, non-HttpOnly only)
  → M3-45.
- Several workspace stores per profile (workspaces) stay
  unbuilt by design (ADR 0046 decision 1) → feature map
  §3 workspaces row when that work is ticketed.
- Cross-site redirect hops fail closed on first-party
  cookies (identity-provider intermediate hops lose
  theirs) → M3-66 (start each hop in the destination
  site's renderer).

Deviations recorded: `docs/product-feature-map.md`
shipped-cell update (the doc-drift audit names the line
when this task flips to done — permitted exception);
six pre-existing test files gained `cookie_store: None`
for the new `AgentRendererConfig` field (mechanical,
no behaviour change); round 4 notes — a typed file URL
is judged as offered by the previous page, so a
cross-site previous page withholds `Strict` cookies
on the re-fetch (fail-closed, recorded here); agent
downloads actually run through the session renderer's
client and share its store, while the window
`DownloadManager`'s agent client (tests only today)
holds a separate memory store — ADR 0046 decision 4
wording matches the reachable path; the PR is over
the ~800-line guideline (four review rounds on one
trust boundary, most bulge test/protocol plumbing)
and was not split because every intermediate state
was either insecure (rounds 1–3 findings) or left
unreachable behaviour.
