---
id: M3-54
title: Click links, and go back, forward and reload
status: done
branch: task/M3-54
agent: opencode/muse-ember-1.1
depends_on:
  - M3-49
  - M3-53
owns:
  - crates/spiral-browser/src/window.rs
  - crates/spiral-browser/src/event_loop.rs
  - crates/spiral-browser/src/tab.rs
  - crates/spiral-browser/src/shell.rs
  - crates/spiral-browser/src/renderer_host.rs
  - crates/spiral-browser/src/bin/spiral-renderer.rs
  - crates/spiral-gyre/
  - crates/spiral-core/src/lib.rs
  - crates/spiral-ui/
  - crates/spiral-browser/tests/window_links.rs
  - tasks/M3-54-links-and-history.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test window_links"
  - "just check"
---

# M3-54 — Click links, and go back, forward and reload

The window handles no mouse input, so the only way to move between
pages is to type an address. There is no back, forward or reload, though
history is recorded (M3-02) and the renderer already accepts `Reload`.

## Goal

1. Clicking a link opens it. The pointer and a status line show where it
   leads.
2. Back, forward and reload work from the keyboard and from buttons, and
   back returns to the previous scroll position.
3. The page that holds the link is the navigation's starting page, so
   `SameSite=Strict` cookies follow M3-49. Back, forward and reload
   repeat the original one.
4. The page-started route refuses trusted hosts using one list. The
   window's host worker makes that list today (`window.rs`, empty) and
   gives it to `RendererHost`; the same list goes to whatever handles
   `RequestNavigate`. `event_loop.rs` checks its own empty list (review
   of PR #155) and only a test runs it, through `BrowserShell`: either
   the window uses it with the shared list, or it is removed.
5. A page cannot send the window to `file:` or a shared-trusted address,
   and `javascript:` links do nothing.
6. Clicks reach the renderer with the element they hit. Running page
   listeners for them is M3-45.
7. Trusted fixture/`about:` surfaces scroll and resize with the
   window (their in-process session renders at the shell
   viewport), and trackpad/momentum input is modelled on the
   M3-53 scroll path (leftover from M3-53 review round 1).

## Integration sketch

Click (browser process) → IPC → renderer finds the link →
`RequestNavigate { url }` → browser checks the address, adds the
starting page from its own record (`TabState::page_url`) →
`RendererHost::ensure_renderer_from`. Boundary: the renderer proposes an
address and never says where the request came from.

## Reachability

`main.rs --window` → `ShellApp` mouse and key handling.

## Result

Done (IPC protocol 10). Pointer input landed in the
window: `CursorMoved`/`MouseInput` hit-test in the
renderer (deepest retained-layout box at the point,
DOM ancestors to an `<a href>`, resolved against the
final URL), `javascript:` targets are no-link, and a
link answer returns as `RequestNavigate`. The host
worker checks page-started navigations (http/https
only, never shared-trusted — one shared trusted-hosts
list now feeds the window worker, the shell's own
classification, and the `BrowserShell` event loop),
records the shown document's origin as initiator from
broker dial records (failing closed cross-site when
the navigation chain left the target's site), and
navigates through the destination site's renderer. Hover answers ride a dedicated channel and
drive the status strip (also Back/Forward/Reload
click zones) and pointer cursor. The shell keeps a
back/forward stack (URL + original initiator + scroll
offset): back/forward restore page and scroll via a
pending-scroll application on adoption, reload repeats
the original initiator without pushing a new entry,
and Alt+arrows/browser keys/F5 work alongside Cmd+R.
Goal 7: trusted fixture/`about:` surfaces repaint at
the shell viewport/scale/scroll through the slice view
renderer, and trackpad pixel deltas scroll directly
(the OS supplies momentum as further events).

Review round 1 (cross-vendor) hardened the trust
boundaries: the click
initiator now comes from the broker's dialled
document origin (post-redirect site actually shown),
never the originally requested URL or a
renderer-claimed frame URL; history entries store
browser-recorded URLs/initiators (the worker stamps
both onto presented frames) and history loads are
transactional (index commits only on adoption,
rolls back on failure, retry keeps its own
url/initiator); view replies are generation-tagged
and dropped for superseded/trusted/failure pages;
pending scroll/resize targets clear on every page
change and never rewind the optimistic offset;
hover answers poll and redraw at idle; synthetic
momentum was removed (the OS delivers it); clicks
under the permission prompt are blocked; and the
page viewport subtracts the status strip so footer
content stays reachable (M3-53's `window_scroll`
expectations updated accordingly — deviation).

Review round 3 (cross-vendor) closed the remaining
widening path: dial records alone could still name a
stale initiator after pooled hops or fabricated
dials. The click initiator is now the granted target
downgraded to a fail-closed sentinel unless the
worker's presented-frame URL is on the same site and
the chain never left the target site; the final URL
stays on display while the validated request is
recorded separately for history; clicked URLs are
recorded shell-side for failure/download/retry paths;
and history loads refuse while one is in flight.
Regression tests cover the pooled-bounce second
visit, failed/download clicks, and double-Back.

Review round 4 (cross-vendor) closed the hover route:
pending navigation state is no longer written from
renderer hover answers at all. The worker returns a
validated URL/initiator with failed clicks (and
neither for misses/refusals), recorded only then for
failure/download/retry paths — a refused `file:` or
`about:` link followed by Reload stays on the current
page (regression-tested with hover-then-click).

Review round 4 (cross-vendor bot): trusted
back/forward/reload duplicated history entries
(the trusted supersede cleared the transactional
flags mid-load). Trusted loads now distinguish a
history load (matching pending entry URL: commit in
place) from a superseding one (clear + push), and
fresh trusted loads reset scroll. Regression test
covers fixture traversal/reload duplication.

Commands run (in this worktree, macOS):

- `cargo test -p spiral-browser --test window_links` —
  15 passed (1 ignored capture): hover shows the
  resolved target and click navigates; `javascript:`,
  `file:` and `about:` links do nothing; back/forward
  restore page and scroll (600px, then 300px); reload
  repeats the navigation (server hit count 1 → 2);
  same-site link click sends the Strict cookie,
  cross-site link click withholds it (server echo);
  trusted fixture surface scrolls/resizes; hovered-then-clicked\n  refused links never become the reload target; a clicked
  redirect shows the final URL; pooled and dialled
  redirect chains fail closed on Strict cookies;
  failed/download link clicks name and retry the
  clicked URL; double-Back while loading is refused.
  Screenshot
  evidence captured by the ignored
  `capture_link_screenshot` test (link bands page with
  the status strip composited onto the headless frame;
  pixel/status assertions are the proof).
- `just check` — ALL GREEN (fmt, clippy `-D warnings`,
  workspace tests, build, orphan-exports, doc-drift),
  re-run after the doc updates below.

Leftovers (each names its owner):

- Page event listeners for clicks (any element, not
  just links) → M3-45 (goal 6 already names it there).
- Form field focus/input from pointer and keys →
  M3-55 (depends on this task).

Deviations recorded: `crates/spiral-browser/src/broker.rs`
(document origin/left-target records for the round-2/3
initiator derivation) and
`crates/spiral-browser/tests/window_scroll.rs`
(strip-subtracted frame expectations) changed outside
`owns:` for the same reasons; `crates/spiral-browser/tests/document_types.rs`,
`page_script.rs` and `shell_isolation.rs` expected-frame
heights updated for the strip-subtracted viewport
(mechanical); `gates/M3.md` window-use row
marked Met (doc-drift names it once M3-53+M3-54 are
done; proof suites pass); `docs/product-feature-map.md`
shipped-cell update (doc-drift-named line for the
scrolling row — permitted exception); goal 4's
"window uses `event_loop.rs` with the shared list, or
it is removed" resolved as one shared trusted-hosts
list (`SHARED_TRUSTED_HOSTS`) consumed by the window
worker, the shell classification, and `event_loop.rs`
— `BrowserShell` itself is retained for the headless
`--hello` path in `main.rs`, so removal was not taken.
