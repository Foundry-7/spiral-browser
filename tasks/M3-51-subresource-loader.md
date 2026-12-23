---
id: M3-51
title: Load external stylesheets
status: done
branch: task/M3-51
agent: opencode/muse-ember-1.1
depends_on:
  - M3-34
  - M3-50
owns:
  - crates/spiral-browser/src/bin/spiral-renderer.rs
  - crates/spiral-browser/src/subresource.rs
  - crates/spiral-browser/src/lib.rs
  - crates/spiral-browser/src/slice.rs
  - crates/spiral-browser/src/broker.rs
  - crates/spiral-network/
  - docs/decisions/
  - crates/spiral-browser/tests/page_subresources.rs
  - tasks/M3-51-subresource-loader.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test page_subresources"
  - "just check"
---

# M3-51 — Load external stylesheets

Nothing fetches a file a page refers to, except same-origin scripts
(M3-24). `README.md` lists this as missing, but no task owned it until
the 2026-12-23 plan check. This task adds the shared loader and its
first user, `<link rel="stylesheet">`. Images follow in M3-52.

## Goal

1. External stylesheets load and apply in document order with the
   `<style>` blocks. `@import` works to a stated depth.
2. One loader, with limits per page on count, bytes and time. A slow or
   missing file delays the first paint only up to a stated limit.
3. Every fetch is judged by the document's policies: CSP, mixed
   content, SRI, `nosniff` and stylesheet content type, referrer,
   cookies, filter rules.
4. Fetches use the broker's `Subresource` purpose, so Local Network
   Access applies.

## Integration sketch

Renderer finds the reference → `spiral_network::Client` under the
document `SecurityContext` → broker connect with
`purpose: Subresource` (M3-34, ADR 0039) → bytes back to the renderer.
Boundary: renderer → network. The page chooses the URL, so the broker's
egress and Local Network Access checks decide, not the renderer.

## Reachability

`main.rs --window` → `ShellApp::navigate_to` → renderer
`serve_navigation` → `page_stylesheet` assembly (after
`navigate_inner` runs page scripts) → `SubresourceLoader`
in `spiral_browser::subresource` over the renderer's
brokered client → Gyre layout and paint.
`page_subresources.rs` covers a stylesheet that applies
(linked, imported, nested, depth-limited) and ones refused
by CSP, SRI, content type/`nosniff`, 404 and the count/time
limits, through real renderer processes; mixed-content
refusal is pinned in `subresource.rs` unit tests (an https
document cannot be served by the plain loopback server).

## Result

Done (ADR 0044). One shared loader,
`spiral_browser::subresource::SubresourceLoader`, now owns
per-page subresource accounting: 32 fetches, 2 MiB per
fetch, 8 MiB total, `@import` depth 3, 3s total budget
from the first fetch. Every refusal (limit, status,
content type, `nosniff`, integrity, client failure) is a
logged skip; rendering proceeds without the sheet.

Per-hop document policy comes from the installed
`SecurityContext` inside `spiral_network::Client` (filter,
mixed content, cookies partitioned by document site,
referrer shaping, HSTS, the CSP fetch verdict), dialled
through the broker with `Subresource` purpose for
non-navigations, so Local Network Access and egress apply
(goal 4). The one client change (owned `spiral-network/`)
is `Client::get_streaming_for_kind`, judging each hop's
CSP verdict under an explicit kind instead of the context's
declared `ScriptElem`; the loader requests `StyleElem`.
Cross-origin stylesheet loads are allowed under that CSP +
broker policy (unlike M3-24's same-origin script subset);
the loader adds status, stylesheet MIME/`nosniff`, size
caps and SRI on top.

The renderer's assembly (`serve_navigation`, after page
scripts) walks the DOM in document order collecting
`<style>` blocks and `<link rel="stylesheet">` items
(`rel` token, `type`, `media` and `disabled` gated as in
M3-50; `href` resolved against the document URL). Inline
blocks keep the CSP inline verdict; linked sheets fetch
through the loader and decode with their declared charset.
Sheets expand through a frame stack: rules split per
M3-50, `@import` (url()/quoted forms) honoured only before
other rules (`@charset` excepted), within depth and media
gates, resolved against the importing sheet's final URL,
fetched through the same loader. Fetches are serial in
document order (ADR 0044 decision 5).

One parser quirk found on the way: `spiral-fmt` keeps void
head elements (`link`, `meta`, `base`) on its open-elements
stack, so following siblings nest inside them in the DOM
(40-link count page: only the first link was a head child).
`spiral-fmt` is outside this task's `owns:`, so the fix
here is in the walk, which recurses into `style`/`link`
elements as well; proper stack behaviour is a leftover.

Commands run (in this worktree, macOS):

- `cargo test -p spiral-browser --test page_subresources`
  — 5 passed: linked sheets apply in document order both
  ways round `<style>` blocks, print-media and disabled
  links do not apply; `@import` applies, nested applies,
  past-depth and late imports do not, and a redirected
  import's relative child resolves against the final URL;
  SRI good applies, CSP `style-src 'none'`, SRI mismatch,
  wrong content type, `nosniff` without a type and 404
  refuse (page still renders), untyped without `nosniff`
  applies; a cross-origin sheet applies under no CSP and
  is refused by `style-src 'self'`; a 40-link page fetches
  exactly the 32-fetch limit (server-recorded) and a
  10s-slow sheet is abandoned at the 3s budget with the
  page rendered.
- `cargo test -p spiral-browser --test page_styles` — 4
  passed (M3-50 regression: assembly rework preserves
  inline/CSP/script-style behaviour).
- `cargo test -p spiral-browser --lib subresource` — 7
  passed (load through loader, zero-budget refusal,
  count limit, per-fetch byte cap, total byte cap stops
  further transfers, refused bodies still charge the
  total, mixed-content refusal under an https document
  context).
- `just check` — ALL GREEN (fmt, clippy `-D warnings`,
  workspace tests, build, orphan-exports, doc-drift),
  re-run after the doc updates below.

Leftovers (each names its owner):

- Images on the same loader → M3-52.
- Browser-process/PNG-slice stylesheet parity and
  `style-src-attr` gating of `style="..."` → M3-64.
- Media evaluation (`media` queries, `@media`) → M3-13;
  stylesheet `@charset` sniffing beyond the transport
  charset also rides with M3-13's CSS depth work.
- Parser void-element stack nesting in `<head>` (see
  above) → M3-58.

Review round 1 (cross-vendor, DeepSeek via `wave.sh review`):
REQUEST CHANGES on one defect — the total byte cap was
checked only after each download, so refused bodies still
transferred. Fixed: the cap refuses before issuing a fetch
once spent, bounds each read by the remaining total, and
charges every completed download (SRI failures included);
a request-counting unit test pins that the transfer stops.
The same round's suggestions are also in: cross-origin
apply/refusal cases pinning ADR 0044 decision 3, a
redirected-import relative-resolution case, empty-`@import`
URL ignored, case/space-tolerant `charset=` parsing, and
`rel="alternate stylesheet"` not applied. `just check`
re-run green on the fixed head.

Review round 2 found the remaining hole in that fix: a
body refused at a byte cap had read bytes charged nowhere,
so 32 oversized sheets could still transfer ~64 MiB
against an 8 MiB total. Fixed by charging each chunk to
the page total as it arrives (including the crossing
chunk and mid-body time-outs; the total budget wins ties
when blaming a refusal), pinned by a unit test where an
8-byte total and an oversized body refuse the second
fetch before any transfer. `just check` re-run green on
the fixed head.

Bot review (`spiral-bot`): round 1 BLOCKED on the same
byte-total defect (fixed via the wave rounds above) plus
non-blockers since fixed — leading CSS comments hid
`@import`/`@charset` probes (comment-stripping helper,
comment-led import tests added), and the stale README line
claiming page stylesheets are ignored (corrected in this
PR as a recorded extra path beyond `owns:`). Rendered
evidence: the ignored `capture_linked_stylesheet_screenshot`
test writes the `/page-basic` frame (red body via a linked
sheet) to `$SPIRAL_SCREENSHOT_OUT`; the PNG was generated
and shown to the owner from the workspace — agents cannot
upload GitHub image attachments from here and no
`pr-evidence` script exists in-tree, so the in-repo proof
is the pixel assertions above. `just check` re-run green
on the fixed head.
