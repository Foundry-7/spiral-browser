---
id: M3-63
title: Download files without freezing the window
status: done
branch: task/M3-63
agent: opencode/openrouter/~deepseek/deepseek-flash-latest
depends_on:
  - M3-59
owns:
  - crates/spiral-browser/src/downloads.rs
  - crates/spiral-browser/src/window.rs
  - crates/spiral-browser/src/error_page.rs
  - crates/spiral-browser/tests/background_downloads.rs
  - tasks/M3-63-background-downloads.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test background_downloads"
  - "just check"
---

# M3-63 — Download files without freezing the window

Found in M3-59, by reading the code. `ShellApp::download_current` waits
for the whole transfer on the window's own thread (`block_on`), so the
window does not redraw or answer keys until a file has finished. M3-59
offers every PDF and archive as a download, so people will meet this.

## Goal

1. A download runs off the window's thread. Browsing carries on.
2. The user can see progress and the result, and can cancel. A cancelled
   download leaves no partial file.
3. Closing the window during a download asks first or cleans up.
4. M3-21's rules still hold: never overwrite, one safe name inside the
   downloads directory.

## Integration sketch

Save key → download worker → progress to the window → result page or
notice. No renderer is involved.

## Reachability

`main.rs --window` → `run_window` → `ShellApp::on_key_press`
(Cmd/Ctrl+D) → `ShellApp::start_download_current` → prepared
destination → `DownloadCommand` to the download worker thread →
`DownloadManager::download_with_progress` → progress and finished
events → `ShellApp::poll_downloads` (window `about_to_wait` and
`RedrawRequested`) → status strip and, for an offered file that is
still the one on screen, `error_page`'s saved/failed/cancelled page.
Cancel is the status-strip
Cancel zone, Escape, or `cancel_download`; `WindowEvent::CloseRequested`
and `Drop` cancel and join the worker so the `.part` file is removed
before close. `background_downloads.rs` serves a slow file and shows the
window still navigates while it arrives.

## Result

Done 2026-01-01.

- **Off the window thread.** `ShellApp::new` moves `DownloadManager` and
  a current-thread runtime onto a dedicated `download_worker` thread.
  `start_download_current` validates the request, sends a
  `DownloadCommand`, records the active transfer and returns at once;
  the worker streams the file and posts `DownloadEvent::Progress` and
  `Finished` messages. `about_to_wait` polls them every 50 ms while a
  transfer runs (and on `RedrawRequested`), so navigation, scrolling and
  redraws continue. `download_current` stays as a synchronous wrapper
  over the same worker for existing direct callers/tests.
- **Progress, result and cancel.** `DownloadManager::download_with_progress`
  reports `DownloadProgress { bytes, total }` from response chunks and
  the `Content-Length` header, and watches a shared `DownloadCancel`
  (`tokio::sync::watch`) in `select!` both while waiting for the response
  and between chunks. A cancelled transfer records
  `DownloadState::Cancelled`, removes its `.part` file and never touches
  the destination. The status strip (cells shown on remote pages, while
  a notice exists, or while a transfer runs) shows progress with any
  declared total and offers a clickable Cancel zone; Escape cancels a
  running download before closing the window. Results appear in the
  strip (`Saved …`, `Download cancelled: …`, `Download failed: …`) and,
  for an offered file, on the saved, failed or new cancelled built-in
  page.
- **Close cleanup.** `WindowEvent::CloseRequested` cancels the active
  transfer and waits for the worker's finished event before exiting;
  `Drop` cancels and joins the worker, removing the `.part` file even on
  an abrupt shell drop.
- **M3-21 rules.** Destinations still come only from
  `suggested_filename`/safe offer name inside the downloads directory;
  `place_without_clobber` still numbers taken names and never overwrites
  (covered by the new background-download test).
- **Decisions.** One transfer runs at a time; a second Cmd/Ctrl+D while
  one is in flight is refused with "a download is already in progress"
  rather than queued. The worker is stopped and joined on close, with
  cancellation breaking a stalled chunk wait promptly.
- **Fix round 1 (PR #247 review).** A finished offered-file download in
  `apply_download_event` now presents its saved/failed/cancelled result
  page only when the shell is still showing that offer (no navigation
  in flight, `download_offer` is still the transfer's offer, and the
  current URL is still the offered URL). Otherwise it records the
  outcome in `last_download`/the status strip only, and never clears a
  `download_offer` that belongs to a newer page or offer. Added two
  regression tests in `background_downloads.rs` (`offered_download_does_not_hijack_a_newer_page`,
  `offered_download_does_not_clobber_a_newer_offer`) that hold an
  offered slow transfer, navigate away or to a second offer, release
  the server, and assert the window stays on the newer page/offer, the
  notice is `Complete`, and the second offer still saves under its own
  server-given name.

Commands run, with outcomes:

Initial implementation:

- `bash scripts/doctor.sh`: healthy.
- `cargo check -p spiral-browser --all-targets`: compiled (workspace
  manifest unused-dependency warnings only).
- `cargo test -p spiral-browser --lib downloads::tests`: 18 passed,
  0 failed (new progress, cancel-before-start and mid-stream cancel
  tests included).
- `cargo test -p spiral-browser --lib window::tests`: 29 passed, 1
  failed — `navigate_to_loopback_records_title_and_history` could not
  spawn the renderer from a lib-only build (`spiral-renderer` binary not
  built by that invocation); the full workspace test run in `just check`
  built it and passed.
- `cargo test -p spiral-browser --test background_downloads`: 5 passed,
  0 failed (window navigates while the slow file is held; cancel leaves
  no partial file; close cleanup; no-overwrite; offered-file saved page).
- `cargo test -p spiral-browser --test window_links --test document_types --test cookie_store`:
  10 + 8 + 15 passed (1 ignored evidence-capture test in window_links),
  0 failed.
- `cargo fmt --all -- --check`: reported formatting diffs in the edited
  files; formatted them with `rustfmt --edition 2021` on the owned files;
  the final `just check` fmt step passed.
- `cargo clippy -p spiral-browser --all-targets -- -D warnings`: clean
  after fixing `manual_map` and `useless_vec`.
- `bash scripts/audit-orphan-exports.sh spiral-browser`: OK, 0 orphans.
- `bash scripts/audit-doc-drift.sh`: after `status: done`, named
  `docs/product-feature-map.md:50` (M3-63 still listed as open); moved
  M3-63 to that row's Shipped column (allowed docs fix per AGENTS.md §4)
  and the audit then reported 0 findings across 19 checks.
- `just check`: first run failed in the unrelated
  `spiral-sandbox` test `deny_default_renders_multiple_writable_roots`
  (temp dir disappeared mid-test); that test passed when rerun alone
  (`cargo test -p spiral-sandbox --lib confinement::seatbelt::tests::deny_default_renders_multiple_writable_roots`:
  1 passed), and a second `just check` ended `=== just check: ALL GREEN ===`
  (fmt, clippy, all workspace tests, build, orphan exports,
  tool-coverage and doc-drift all passed).

Fix round 1:

- `bash scripts/doctor.sh`: healthy.
- `cargo test -p spiral-browser --test background_downloads`: first
  run of the new regression tests failed because the `/slowfile`
  navigation was served slowly and timed out, and the second because
  `open` asserted `navigation_error() == None` on an offered-file page;
  after serving the offered file fast on the navigation request and
  waiting with `settle_nav`: 7 passed, 0 failed (the 5 original tests
  plus `offered_download_does_not_hijack_a_newer_page` and
  `offered_download_does_not_clobber_a_newer_offer`).
- `just check`: `=== just check: ALL GREEN ===` (fmt, clippy, all
  workspace tests including all 7 `background_downloads` tests, build,
  orphan exports, tool-coverage and doc-drift all passed).

Leftovers: none.
