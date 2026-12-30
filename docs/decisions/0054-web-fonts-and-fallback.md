# ADR 0054 — Web fonts download through the shared loader; no system fonts

- **Date:** 2026-12-29
- **Status:** Accepted (implemented on branch `task/M3-69` for owner review; not yet merged)
- **Task:** M3-69
- **Builds on:** ADR 0044 (one subresource loader),
  ADR 0047 (bundled outline fonts), ADR 0034 (deny-default
  Seatbelt renderer profile)
- **Supersedes:** nothing. ADR 0047 deferred system-font
  fallback and `@font-face` downloads to M3-69; this ADR
  settles both.

## Context

ADR 0047 shipped ten subsetted Noto faces embedded in every
binary: Latin, Greek, Cyrillic and common symbols measure
and draw as real outlines, anything else draws `.notdef`,
and `@font-face` rules were skipped. The M3-69 goal asks
for three things: `@font-face` downloads through the shared
subresource loader under the document policies; fallback
beyond the bundle for scripts the subset does not cover
(CJK, Arabic, Devanagari, …), by system fonts or a wider
bundle, with any sandbox read rule recorded; and colour
emoji, or an explicit recorded gap.

## Decision

1. **`@font-face` downloads in the renderer, through the
   document policy path.** During stylesheet assembly
   (`drain_sheet_frames`), an `@font-face` chunk — a
   descriptor block the stylesheet parser cannot represent
   — is intercepted, parsed by Gyre (`parse_font_face_block`:
   family, `src` candidates with `format()` hints, weight,
   style, `unicode-range`), and handed to `load_page_fonts`
   with the owning sheet's base URL, so relative `src`
   URLs resolve against the sheet that declared them, as
   CSS requires. Inline `<style>`, linked sheets and
   `@import`ed sheets all reach this path. Candidates are
   tried in `src` order until one downloads and parses:
   - `url(...)` network references fetch through
     `slice::fetch_web_font` over the renderer's brokered
     client with the document `SecurityContext` installed:
     CSP fetch kind `Font` (`font-src` → `default-src`) per
     hop, mixed content, HSTS, filter, partitioned cookies
     and the broker's `Subresource` purpose inside the
     client; then status and `nosniff` font-type
     enforcement, SRI where an integrity value is declared
     (no `@font-face` descriptor carries one today; a
     linked sheet's own `integrity` is judged by the loader
     as before), and an sfnt parse check here. A `format()`
     hint this engine cannot read (`woff`, `woff2`, `eot`,
     `svg`) skips to the next candidate.
   - `data:` references decode inline under the same
     budget (`slice::decode_data_font`: forgiving base64
     or percent-decoding), after the document CSP judges
     the `data:` URL itself under `font-src`.
   - `local(...)` is never honoured. A page supplies font
     *bytes* only through the fetch/decode path above; it
     cannot name a file on the user's machine, and cannot
     probe which local fonts are installed. The confined
     renderer could not read such a file in any case.
   Every refusal is named in the renderer log and falls
   through to the next candidate, then to the bundle;
   rendering never waits past the budget.

2. **Budget: one whole-page budget through the shared
   loader.** Font candidates fetch through
   `SubresourceLoader`'s font kind (`fetch_font`, CSP
   fetch kind `Font` inside the client's fetch), charged
   to the same per-page limits as stylesheets and images
   (32 fetches, 2 MiB per fetch, 8 MiB total, 3-second
   time budget), charged as bytes arrive including
   refused bodies. There is no second, font-only budget:
   a page cannot spend 32 + 32 fetches or 8 MiB + 8 MiB
   before its first paint (ADR 0044: one whole-page
   resource budget). Inline `data:` fonts charge the same
   counters through `charge_data_font` after decoding.
   The browser-process PNG slice loads no subresources at
   all (ADR 0044's recorded subset), so `@font-face` does
   not apply there either.

3. **Registered faces join selection, measurement and
   drawing.** Downloaded faces register per tab session
   in Gyre (`WebFontRegistryHandle::set_page_web_fonts`,
   one handle per renderer tab session, replaced wholesale
   per navigation; the displaced faces are returned and
   snapshotted so a rolled-back navigation — including
   the adopted-POST path — restores the previous page's
   registry). A renderer process serves several same-site
   tabs, so the registry is per session, never
   process-global: navigating one tab cannot replace
   another tab's faces, and the session is activated
   around the tab being served for layout, paint and
   caret measurement. A `font-family` list resolves to the
   first registered family it names, keeping the first
   known generic in the list as fallback; within a family
   the best weight/style match shapes first. `unicode-range`
   gates coverage during shaping, unparseable bytes are
   refused at the registry gate, and each face's own
   units-per-em scales its advances in both shaped
   measurement and outline drawing, so web faces need not
   share the bundle's 1000. Baseline and paint bounds use
   the extents of the faces that actually shaped the run,
   never the first registered face unconditionally. A face
   the page did not download can never be registered.

4. **No system fonts; no wider bundle yet.** Scripts the
   bundle does not cover draw real glyphs when the page
   supplies them via `@font-face` (decision 1 works for
   any script), fall back across the bundled families,
   and otherwise draw `.notdef`. Reading system fonts was
   rejected for now: per-platform discovery (Core Text on
   macOS, Fontconfig on Linux, DirectWrite on Windows)
   is platform surface this engine otherwise does not
   carry; face availability would differ on every CI
   runner and user machine, against the byte-identical
   fixture culture ADR 0047 recorded; and the confined
   renderer's deny-default Seatbelt profile (ADR 0034)
   would need traced read allows for the system font
   directories on macOS plus corresponding Linux/Windows
   applicator rules, enlarging the trusted read surface
   for a pre-alpha engine. A wider vendored bundle was
   likewise deferred: the current subset is 2.0 MB, and
   CJK/Arabic/Devanagari coverage would multiply that
   with faces whose shapes most pages never need, where a
   `@font-face` download is bounded by the page budget
   above. Bare uncovered text with no page-supplied font
   therefore remains `.notdef`; the choice between wider
   bundled subsets and a measured system-font design
   (including its sandbox rules) is follow-up M3-129.

5. **Colour emoji is the remaining gap.** Emoji codepoints
   measure and draw as `.notdef` like any other uncovered
   script. Drawing colour emoji needs layered-colour
   (COLR/CPAL) or bitmap-strike (CBDT/sbix) composition in
   the rasteriser, which today fills single glyph
   outlines; that work is follow-up M3-130, recorded here
   rather than left silent, per the task goal.

## Consequences

- Real pages' own fonts now shape, measure and draw:
  brand faces, and @font-face-supplied CJK/Arabic/etc.
  faces for scripts the bundle lacks, within the stated
  budget and under `font-src`.
- WOFF/WOFF2 — the format most font CDNs serve first —
  is refused by name until M3-128 adds decoding; a
  `src` list with an sfnt fallback candidate still lands.
  (`format(woff2)`-only lists draw the bundle fallback.)
- Font bytes share the loader's one page budget with
  stylesheet and image bytes, so a page's total
  subresource spend is bounded once, not twice.
- Emoji and bare uncovered scripts still show `.notdef`
  boxes until M3-129/M3-130.

## Wiring

M3-69 (`spiral_gyre::fonts` parsing/registry/selection,
`spiral_browser::subresource::SubresourceLoader::fetch_font`
and `charge_data_font`, `spiral_browser::slice::fetch_web_font`
/ `decode_data_font`, the renderer's `load_page_fonts` and
the per-session registry restores on its navigation rollback
paths, per-face advance scaling in `spiral-gyre::fonts`
measurement and `spiral-render` drawing).
