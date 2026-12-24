---
id: M3-55
title: Type into forms and submit them in the window
status: done
branch: task/M3-55
agent: opencode/muse-ember-1.1
depends_on:
  - M3-54
  - M3-56
owns:
  - crates/spiral-browser/src/window.rs
  - crates/spiral-browser/src/mcp.rs
  - crates/spiral-browser/src/renderer_host.rs
  - crates/spiral-browser/src/bin/spiral-renderer.rs
  - crates/spiral-gyre/
  - crates/spiral-paint/
  - crates/spiral-core/src/lib.rs
  - crates/spiral-browser/tests/window_forms.rs
  - tasks/M3-55-window-forms.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test window_forms"
  - "just check"
---

# M3-55 — Type into forms and submit them in the window

Forms can be filled in and sent only by an agent (`submit_form`,
M2-21). A person using the window cannot search or sign in anywhere.

## Goal

1. Text fields, checkboxes, radio buttons, selects, text areas and
   buttons draw and take input. Password fields hide what is typed.
2. Keyboard focus moves with Tab and is visible.
3. Enter or the submit button sends the form by GET or POST, under the
   same rules as the agent path (starting page, `form-action`, mixed
   content, cookies).
4. Typing uses the system's text input, so other keyboard layouts, IME
   and paste work here and in the address bar. The window reads physical
   US keys today.

## Integration sketch

Key and text events (browser process) → IPC → renderer field state →
submit plan → browser checks it → navigation. Boundary: the renderer
holds the field contents; the browser decides whether and where a form
may be sent, as in ADR 0042.

## Reachability

`main.rs --window` → focused field → submit → `RendererHost`.

## Result

Done (IPC protocol 11). The window drives form fields
in the renderer over new `FieldClick`/`FieldText`/
`FieldKey` messages answered by `FieldAck`: the renderer
hit-tests controls (deepest box, then ancestors), holds
live field state (`spiral_paint::FormState`: values,
checkedness, selections, focus, caret -- reset on every
adopted page, kept in step by agent `type_text`), and
collects successful controls for submission plans
(named, enabled; checkbox/radio only when checked with
`value` or `on`; select's selected option; textarea
content; the activator submit button), applying the
document's `form-action` verdicts before any fetch. The
browser checks the plan (http/https only, never
shared-trusted, initiator from its own presented-page
record via the M3-54 derivation), drives GETs as trusted
navigations with the query replaced, and POSTs run in
the destination site's renderer (grants opened
browser-side, submitting document's policy context
carried in the plan, navigation-purpose fetch with
manual per-hop mixed-content/form-action checks and
redirect handling: same-site hops stay in-process with
truthful final URLs, cross-site hops hand back to the
browser to re-drive, with the initiator downgraded to
the fail-closed sentinel after any cross-site hop so a
bounce back to the submitting site cannot resend its
Strict cookies, and 307/308 replays resend the browser's
own body). Failures surface through the
click-failure path (failure page / download offer). Gyre sizes
controls as replaced boxes (`size`/`cols`/`rows`,
selects from their widest option, checkbox/radio a
font-size square); paint draws field surfaces, masked
passwords, caret, checked/radio glyphs, select label
with arrow, wrapped textarea lines, input-button labels
and the focus ring. Typing uses winit logical keys plus
IME commits (IME enabled exactly while a field or chrome
editor is active) and Cmd/Ctrl+V paste via arboard, in
fields and in the address/find bars alike; physical-key
mapping remains only as a fallback. Subsets recorded:
click caret is prefix-width fit, selects cycle on
click/Space/arrows (no popup menu), textarea content
past the visible rows is not scrolled to, `multiple`
selects submit the first selected option, readonly
fields focus but do not edit, and IME composition
previews are not painted (commits land whole).

Commands run (in this worktree, macOS):

- `cargo test -p spiral-browser --test window_forms` —
  11 passed (1 ignored capture): typed GET submission
  (`q=hello+world`) via Enter; Tab focus order through
  user/password/checkbox/radio with Space toggles,
  masked-password ink proof, and click-submit POST body
  (`user=alice`, `pw=secret`, `agree=yes`, `choice=a`,
  `color=g`, `note=hello`, `go=Send` — radio A replacing
  B); select cycling plus textarea caret append verified
  in the POST body; Strict same-site/cross-site POST and
  GET cookie tests, cross-site 307 replay in the
  destination renderer, same-site 303-to-GET landing,
  `form-action 'none'` blocking, failed GET/POST
  surfacing, and A→B→A bounce-back redirects (303 and
  307) proving the submitting site's Strict cookies stay
  home when a partner redirects back. Screenshot evidence in
  `crates/spiral-browser/tests/fixtures/page-forms.png`
  (ignored `capture_forms_screenshot`): alice typed,
  `••••••` masked, checkbox checked with focus ring.
- `cargo test -p spiral-browser` (full suite) and
  `cargo test -p spiral-gyre -p spiral-paint -p spiral-render`
  — green after the protocol and paint changes.
- `just check` — ALL GREEN (fmt, clippy `-D warnings`,
  workspace tests, build, orphan-exports, doc-drift),
  re-run after the record edits below.

Deviations recorded: `crates/spiral-browser/src/slice.rs`
(`RenderImages` gains the `forms` field paint threads,
mirroring M3-52's images threading through the same
struct), `crates/spiral-browser/src/event_loop.rs` (one
`FieldAck` arm in its exhaustive renderer-message match),
and `crates/spiral-browser/Cargo.toml` (`arboard` for
paste; no clipboard capability existed in the tree). The
capture PNG is committed at
`crates/spiral-browser/tests/fixtures/page-forms.png`
beside the owned test. The bundle subset gained
U+25A0–25FF (geometric shapes for select/radio paint;
hashes in the assets README updated).

Review round 1 (cross-vendor, REQUEST CHANGES) reworked
submission routing: POSTs now run in the destination
site's renderer (`RendererHost::ensure_renderer_for_submit`
opens browser-recorded grants and attaches without a
`Navigate`; the plan carries the submitting document's
CSP/referrer context for the fetch), fixing per-site
isolation and broker `SameSite`/first-party mediation
for same-site and cross-site POSTs alike (tested at the
wire: Strict withheld cross-site, first-party `loc`
stored and sent after). Failed GET/POST submissions
surface through the click-failure path (`show_failure`
with the validated URL/initiator, downloads included)
instead of wedging the tab on an empty renderer, and
the renderer snapshots/rolls back session state when a
POST page fails to present. `field_focused` clears (with
IME sync) on every navigation, fixture load and
built-in page. Also fixed: dead-key fallback skipped,
blur repaints, Enter on push/reset buttons activates
instead of submitting, chrome paste strips newlines, and
the assets README hashes regenerated.

Review round 2 (cross-vendor, REQUEST CHANGES) replaced
the LNA tracker seeding (which poisoned destination
renderers' address-space state) with navigation-purpose
POST fetches: the destination dial itself records the
tracker's space from the destination's real peer, and
`BrokerPolicy` records the adopted POST document
(`NavigationGrants::note_document`, in `broker.rs`
outside `owns:`) so the next click's initiator chain
establishes. Redirects are handled manually with
per-hop mixed-content/form-action checks against the
submitting document (same-site hops stay in-process
with truthful final URLs; cross-site hops hand back to
the browser as `FormRedirect` and re-drive in the new
destination renderer, Strict judged against the
original presented page). The browser overwrites the
plan's source URL with its own presented record before
sending it onward. `Client::post`'s
`application/octet-stream` content type (also the agent
path's) is pre-existing network-crate behaviour →
M3-47. Windows CI also caught the renderer main thread
overflowing Windows' 1 MiB default stack on the AVIF
image page (layout/paint recursion depth); the renderer
now runs its runtime on an explicit 8 MiB-stack thread,
matching the macOS/Linux default headroom.

Review round 3 (cross-vendor) caught an A→B→A bounce
re-samesiting the initiator (partner-chosen URL/body
with the submitting site's Strict cookies): every
cross-site hop now downgrades the chain initiator to
the fail-closed sentinel and 307/308 replays resend the
browser's own body (bounce-back tests above). Also
fixed there: AltGr typing allowance, and the PR-body
test count.

Leftovers (each names its owner):

- IME composition previews, text selection/clipboard
  editing operations, real select popup menus, textarea
  scrolling → M3-70 (created in this PR).
