---
id: M5-17
title: File System Access API
status: todo
branch:
agent:
depends_on:
  - M4-32
  - M3-10
  - M4-43
owns:
  - crates/spiral-vortex/
  - crates/spiral-storage/
  - crates/spiral-browser/
  - crates/spiral-browser/tests/page_file_system.rs
  - docs/decisions/
  - tasks/M5-17-file-system-access-api.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test page_file_system"
  - "just check"
---

# M5-17 — File System Access API

## Goal

1. `showOpenFilePicker`/`showSaveFilePicker`/`showDirectoryPicker` with browser-owned OS picker UI and explicit user gesture/permission per handle; `FileSystemFileHandle`/`FileSystemDirectoryHandle`/`FileSystemWritableFileStream` read/write/create/remove/entries and permission query/request.
2. Origin Private File System via `navigator.storage.getDirectory()` using M3-10 OPFS quotas/snapshots; persisted file/directory handles are origin-scoped, require re-verification when permissions lapse, and never expose paths outside user-chosen roots.
3. All disk access happens in the browser/helper process through brokered handle operations; renderer/worker gets capability-bound handles, bounded IO, no arbitrary path traversal or symlink escape; private windows deny persistent picks.
4. Prove picker grant/deny, read/write, OPFS, permission revocation and traversal refusal via `page_file_system.rs` loopback tests with fake picker backend + platform smoke notes.

## Integration sketch

Renderer script calls picker → browser permission/OS dialog (explicit user gesture) → browser stores handle token bound to origin/root → renderer read/write requests over IPC validated against token/path; disk IO in browser/helper process, renderer sandbox unchanged. Any new IPC bumps `PROTOCOL_VERSION` with handle/operation limits.

## Reachability

Page script → Vortex File System Access bindings → browser file-handle broker → OS file/OPFS. Prove with `page_file_system` tests.

## Result

_Not started._
