---
id: M4-39
title: Bookmarks, history, downloads UI and import/export
status: todo
branch:
agent:
depends_on:
  - M3-54
  - M3-63
  - M4-38
owns:
  - crates/spiral-browser/src/bookmarks.rs
  - crates/spiral-browser/src/history.rs
  - crates/spiral-browser/src/downloads.rs
  - crates/spiral-browser/src/shell.rs
  - crates/spiral-storage/
  - crates/spiral-browser/tests/organisation.rs
  - tasks/M4-39-bookmarks-history-downloads-import-export.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test organisation"
  - "just check"
---

# M4-39 — Bookmarks, history, downloads UI and import/export

## Goal

1. Bookmarks: add/edit/move/delete, folders, search, favicon display (M4-04), stored per profile in `spiral-storage`; history view/search/delete and configurable retention; downloads UI with progress, pause/resume where supported, open/reveal/save prompts and danger warnings (M3-21 rules kept, M3-63 background worker).
2. One-shot import/export: bookmarks and history from Chrome/Firefox/Safari export formats (HTML/JSON), profile archive export/import of settings/bookmarks/history; passwords only via the OS credential store and M4-vault plumbing, never plaintext files.
3. All organisation data is profile-scoped and survives restart; clearing history/data removes links without touching unrelated profiles; large histories stay searchable without blocking the UI.
4. Prove CRUD, search, restart persistence, download completion/pause resume and import/export round-trip via `organisation` tests.

## Integration sketch

Browser-owned stores under the selected profile; import/export reads/writes only user-chosen files through the browser process (never renderer paths), archives are validated before replace. Password import is gated through the credential store (`M5-18`) and never logged; no new renderer network/file access.

## Reachability

`main.rs --window` → shell organisation UI → profile stores/downloads/import-export → filesystem prompts via browser. Prove with `organisation` test suite.

## Result

_Not started._
