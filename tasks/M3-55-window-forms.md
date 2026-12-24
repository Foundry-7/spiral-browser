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
navigations with the query replaced, and POSTs round-trip
through the renderer's existing form fetch (policy
context swapped to the `Form` kind, response adopted and
presented with `Frame` + `NavigateComplete`). Gyre sizes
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
  3 passed (1 ignored capture): typed GET submission
  (`q=hello+world`) via Enter; Tab focus order through
  user/password/checkbox/radio with Space toggles,
  masked-password ink proof, and click-submit POST body
  (`user=alice`, `pw=secret`, `agree=yes`, `choice=a`,
  `color=g`, `note=hello`, `go=Send` — radio A replacing
  B); select cycling plus textarea caret append verified
  in the POST body. Screenshot evidence in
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

Leftovers (each names its owner):

- IME composition previews, text selection/clipboard
  editing operations, real select popup menus, textarea
  scrolling → M3-70 (created in this PR).
