# ADR 0044 — One subresource loader, with stated limits

- **Date:** 2026-12-23
- **Status:** Accepted (implemented on branch `task/M3-51` for owner review; not yet merged)
- **Task:** M3-51
- **Builds on:** ADR 0039 (renderer socket broker),
  M3-22 (per-document security context), M3-24 (same-origin
  script fetches in the renderer), M3-34 (broker purposes
  and Local Network Access), M3-50 (`<style>` blocks in the
  cascade)

## Context

Until M3-51 the only file a page could make the browser
fetch was a same-origin classic script, fetched by
renderer-local code (`fetch_script_text`) with its own
status, MIME, size-cap and SRI checks. External
stylesheets — the common case for real pages — were not
fetched at all. Adding images and later font/media loads
by copying that code per resource kind would multiply the
policy surface and the limit accounting. M3-51 therefore
adds the shared loader this ADR records, with linked
stylesheets as its first user.

## Decision

1. **One loader, `spiral_browser::subresource`.**
   `SubresourceLoader` is created per navigation and bounds
   the whole page's subresource work: at most 32 fetches,
   2 MiB per fetch, 8 MiB in total, an `@import` depth of
   3 (the document's own sheets are depth 0), and a 3-second
   total time budget from the first fetch. A fetch that
   refuses — limit, status, type, integrity, client's own
   refusal — is logged and skipped; rendering proceeds
   without it, so first paint is delayed by at most the
   stated budget.
2. **Per-fetch CSP kind in the client.**
   `Client::get_streaming_for_kind(url, kind)` judges each
   hop's CSP fetch verdict under the given kind instead of
   the installed document context's declared kind (which
   stays `ScriptElem` for the script path). Everything else
   per hop is unchanged: HSTS, mixed content, filter,
   partitioned cookies, referrer shaping, CORS gate, and
   the broker dial with `Subresource` purpose for
   non-navigations, so Local Network Access and egress
   policy apply to subresources as to scripts.
3. **Stylesheets may load cross-origin; scripts may not
   (yet).** The loader does not refuse cross-origin
   stylesheet fetches. The document CSP is the page's own
   policy surface for them (`style-src-elem` → `style-src`
   → `default-src`, per hop, redirects included), and the
   broker decides reachability. Classic scripts keep the
   M3-24 same-origin subset, including its redirect-final
   check.
4. **Stylesheet type rule.** A present `Content-Type`
   whose essence is not `text/css` refuses the sheet; an
   absent type applies only without `nosniff` (`nosniff`
   forbids deciding the type from the body). `integrity`
   is honoured when present (sha256 tokens via the
   existing `sri_matches`), as for scripts.
5. **Document order everywhere.** Linked sheets, `<style>`
   blocks and `@import`s are assembled in document order
   at render time (after page scripts, M3-50), fetches
   serially in that order. An `@import` after any other
   rule in its sheet is ignored, per CSS. Fetches are
   serial for now; parallelism changes nothing about the
   limits and can arrive when measurement asks for it.

## Consequences

- `<link rel="stylesheet">` and `@import` apply in
  renderer-loaded pages, bounded by the limits above;
  a slow or missing sheet costs at most the remaining
  budget, then rendering proceeds.
- The browser-process refresh path and the PNG slice still
  render with an empty author sheet; collection parity
  there is M3-64.
- Images (M3-52) reuse the loader's accounting and fetch
  path; their decoding and layout integration are that
  task's, not this ADR's.

## Wiring

M3-51 (`spiral_browser::subresource`, the renderer's
stylesheet assembly, `Client::get_streaming_for_kind` in
`spiral-network`).
