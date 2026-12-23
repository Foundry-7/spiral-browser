---
id: M3-56
title: Keep cookies in the browser process and across restarts
status: claimed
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

_Not started._
