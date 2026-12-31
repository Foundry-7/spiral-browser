---
id: M3-63
title: Download files without freezing the window
status: claimed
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

`main.rs --window` → save key. `background_downloads.rs` serves a slow
file and shows the window still navigates while it arrives.

## Result

_Not started._
