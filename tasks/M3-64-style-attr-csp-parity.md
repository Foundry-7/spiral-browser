---
id: M3-64
title: Gate style attributes by CSP, and page styles and images on every render path
status: blocked
branch: task/M3-64
agent: opencode/openrouter/~deepseek/deepseek-flash-latest
depends_on:
  - M3-50
owns:
  - crates/spiral-gyre/
  - crates/spiral-browser/src/slice.rs
  - crates/spiral-browser/src/bin/spiral-renderer.rs
  - crates/spiral-browser/src/window.rs
  - crates/spiral-browser/tests/page_styles.rs
  - crates/spiral-browser/tests/page_images.rs
  - tasks/M3-64-style-attr-csp-parity.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test page_styles"
  - "cargo test -p spiral-browser --test page_images"
  - "just check"
---

# M3-64 — Gate style attributes by CSP, and page styles and images on every render path

Found in M3-50's Result and its cross-vendor review round 1
(PR #159). M3-50 applies a page's `<style>` blocks, judged by
the document CSP, on the renderer path only. M3-52 added
images on that same path only. Three gaps stay at that same
plumbing site.

## Goal

1. `style="..."` attributes are judged by the CSP
   `style-src-attr` chain (`style-src-attr` → `style-src` →
   `default-src`, via the existing `CspFetchKind::StyleAttr`
   verdict), like `<style>` blocks are judged since M3-50.
   The renderer/slice side decides; Gyre gains the mechanism
   to suppress the inline-style tranche when the document
   policy refuses. With no document CSP, attributes apply
   exactly as today.
2. Page `<style>` collection is shared so every render path
   agrees: the browser-process refresh path (`window.rs`
   `refresh_frame`, trusted surfaces) and the PNG slice
   (`fetch_and_render`) apply the same rules as the renderer
   path, instead of an empty author sheet. A collection
   helper in `slice.rs` (with the renderer's per-block CSP
   filtering kept on its path) is the natural shape.
3. The same parity for images (found in M3-52): the
   browser-process refresh path and the PNG slice load and
   decode page images (through the shared loader and
   `spiral-imagedecoder`, as the renderer does since
   M3-52) instead of rendering with an empty image store.

## Integration sketch

Renderer `navigate_inner` installs the document
`SecurityContext` before scripts run → after scripts,
`serve_navigation` (and any successor collection point)
computes style verdicts from it → Gyre's cascade consumes
the verdicts → layout and paint. Trusted browser-process
surfaces have no document CSP context, so their styles and
attributes apply unfiltered. Nothing crosses a process
boundary beyond what M3-50 already added.

## Reachability

`main.rs --window` → `ShellApp::navigate_to` → renderer
`serve_navigation` → `slice::inline_style_attributes_allowed`
(goal 1, installed document `SecurityContext`), and
browser-process `window.rs` `refresh_frame` plus slice
`fetch_and_render` → `slice::collect_page_stylesheet` /
`slice::collect_inline_page_stylesheet` and
`slice::load_page_images_from_dom` (goals 2 and 3). `page_styles.rs`
covers the renderer and slice paths through real renderer processes
and the slice entry points; `page_images.rs` covers the slice image
path; `window.rs` unit tests cover trusted `refresh_frame`.

## Result

Done. Three changes, all inside `owns:`:

1. **Style-attribute CSP gating.** `slice::inline_style_attributes_allowed`
   asks the document headers' `StyleAttr` inline verdict (`style-src-attr`
   → `style-src` → `default-src`; no document CSP means allowed). The
   renderer (`serve_navigation` and `present_adopted_page`) and the PNG
   slice (`fetch_and_render`, with response and `<meta>` policies merged
   into the document `SecurityContext`) compute it and pass it through
   `RenderImages::inline_styles_allowed`. Gyre gained
   `without_inline_style_attributes` (re-exported at the crate root), a
   filtered DOM view that removes inline `style` attributes; slice layout
   and paint and the renderer's background-image resolution use it when
   the verdict refuses, so the inline-style tranche is suppressed without
   mutating the live DOM. With no document CSP the view is never
   filtered and attributes behave exactly as before. Colocated Gyre and
   slice tests pin the helper, the chain fallback/override order, meta
   CSP, media/type/order collection and rule isolation.
2. **Shared page stylesheet collection.** `slice.rs` now owns
   `StylesheetItem`, `collect_stylesheet_items`,
   `collect_element_text`, the CSS chunk splitter, `@import`/`@font-face`
   sheet expansion, charset decoding and sheet-relative background URL
   absolutisation, exposed as `collect_inline_page_stylesheet` (sync,
   fetch-free) and `collect_page_stylesheet` (async, shared loader and
   client). The renderer's `page_stylesheet` delegates to the shared
   collector with the installed document headers (keeping per-block
   `style-src-elem` filtering on its path); `fetch_and_render` installs
   the document `SecurityContext` and calls the same collector, so
   `<style>`, linked sheets and `@import`s apply there; trusted
   `refresh_frame` calls it with no headers/context so trusted styles
   apply unfiltered. `render_html_frame`, `render_html` and
   `render_dom_frame` now collect inline `<style>` blocks too.
3. **Shared page images.** `slice::load_decoded_image` is the single
   fetch/decode step (shared loader + `spiral-imagedecoder`);
   `slice::load_page_images_from_dom` collects `<img src>` and CSS
   `background-image` references (skipping hidden subtrees, respecting
   inline-style suppression), fetches once per `(URL, integrity)`, applies
   the decoded-byte cap and fills sizes/store/base URL.
   `fetch_and_render` and `refresh_frame` use it; the renderer's
   `load_page_images` uses the shared decode step and filtered view for
   its `srcset`-aware collection, and retains `inline_styles_allowed`
   in `RenderImages` so scroll/resize repaints agree. `refresh_frame`
   owns a browser-process `trusted_client`/runtime for these shared
   helpers.

Commands run (in this worktree, macOS):

- `cargo test -p spiral-browser --test page_styles` — 6 passed, 0
  failed (style rules/order/media/type, document + meta CSP on `<style>`,
  style-attribute `style-src-attr` chain cases including nonce default
  block, and the PNG slice applying inline/linked styles under CSP).
- `cargo test -p spiral-browser --test page_images` — 8 passed, 1
  ignored (evidence-only capture), including the new slice image path:
  `<img>`/sizing/background draw, CSP/SRI refusals, `alt` ink.
- `cargo test -p spiral-browser --lib trusted_refresh_applies_page_styles_and_loads_images`
  — 1 passed (trusted `refresh_frame` applies a style block and draws an
  image from loopback through the shared helpers).
- `just check` — ALL GREEN (fmt, clippy `-D warnings`, workspace tests,
  build, orphan-exports 0 dead across 25 crates, tool-coverage, doc-drift
  0 findings across 19 checks).

Leftovers: none for the M3-64 goals. The shared image collector on the
slice/trusted paths covers M3-52's `<img src>` and `background-image`
paths; M3-65's `srcset`/`sizes` candidate selection remains
renderer-only, and `@font-face` downloads remain renderer-only on the
slice/trusted paths (the shared collector returns the descriptor list,
which those callers do not yet load) — the existing M4-07 responsive
image delivery task owns `<picture>`/`image-set` and sharing candidate
selection, and M3-69/M3-128/M3-130 record the renderer-only web-font
scope. No `srcset` or font behaviour was stubbed or claimed here.

### Fix round (PR #250 review, 2027-01-01)

Blocked on review finding 2; finding 1 is fixed.

1. **Slice resolves the document against the final response URL (fixed).**
   `fetch_and_render` in `crates/spiral-browser/src/slice.rs` now fetches
   through `Client::get_streaming` + `read_document` (non-2xx still returns
   `BadStatus` without reading the body) and derives `document_url` from
   `response.final_url()`, falling back to the requested URL when empty.
   The installed document `SecurityContext` and relative stylesheet/image
   resolution therefore follow redirects. Regression tests: a 302 to
   `/dir/page` with a relative `<link href="s.css">` in
   `tests/page_styles.rs`, and a 302 with a relative `<img src="pic.png">`
   in `tests/page_images.rs`.
2. **Duplicate `Content-Security-Policy` headers (blocked — needs scope).**
   `ResponseSecurityHeaders::collect` still receives a single-value map:
   `StreamingResponse::headers()` and `HttpResponse.headers` are both the
   last-wins `HashMap` built by `response_headers_map`/`headers_to_map`
   (`crates/spiral-network/src/lib.rs`), and the duplicate-preserving
   `RawHop.headers` list is private to `spiral-network`; no public API
   exposes it, so `slice.rs` (the only owned fetch site) cannot pass every
   CSP header value to the collector. A temporary two-CSP probe
   (`content-security-policy: style-src-attr 'none'` followed by
   `content-security-policy: img-src 'self'`) failed on the renderer path
   too (`style_attributes_are_gated_by_the_document_csp`), confirming the
   collapse happens in `spiral-network` before either path collects
   headers; the probe was removed again so the accept commands stay green.
   Next action: the orchestrator widens M3-64's `owns:` on `main` to
   include `crates/spiral-network/src/lib.rs`; the fix round then adds a
   duplicate-preserving accessor to `StreamingResponse`, collects
   `ResponseSecurityHeaders` from it in `fetch_and_render` (and the
   renderer's `navigate_inner` for parity), and adds the two-CSP slice
   regression test.

Commands run (in this worktree, macOS):

- `cargo test -p spiral-browser --test page_styles` — 6 passed, 0 failed.
- `cargo test -p spiral-browser --test page_images` — 8 passed, 0 failed,
  1 ignored (evidence capture).
- `just check` — ALL GREEN (fmt, clippy `-D warnings`, workspace tests,
  build, orphan-exports 0 dead across 25 crates, tool-coverage, doc-drift
  0 findings across 19 checks).
- Temporary two-CSP probe (removed before hand-in):
  `cargo test -p spiral-browser --test page_styles style_attributes_are_gated_by_the_document_csp`
  — 0 passed, 1 failed at the two-CSP assertion on the renderer path, the
  evidence for finding 2 above.
