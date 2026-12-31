# 0055 — Page storage channel and bindings (M3-10)

## Context

M2-09 shipped the origin-partitioned storage engine in
`spiral-storage` with no JavaScript surface. M3-10 adds page
script bindings (`localStorage`, `sessionStorage`, `indexedDB`,
OPFS/`navigator.storage`) and IndexedDB depth (indexes, cursors,
inline key paths, multi-request transactions).

Page storage APIs are synchronous in script, while the main
renderer transport (`spiral-core::IPCMessage`) is an async
message loop owned by the session and lives in a crate outside
this task's scope. Storage partitions must also be decided by
the browser process from its own navigation records, never from
renderer claims.

## Decision

- Add a **separate per-renderer storage channel** beside the
  main IPC and socket broker endpoints (`--storage`,
  `--storage-token`), framed as `u32 LE length | postcard
  payload` with a 64 MiB cap. The channel is created and served
  in `spiral-browser::storage_ipc`; the sandbox profile grants
  its socket/pipe exactly like the broker endpoint. The first
  frame presents the per-spawn token (constant-time compare),
  and every request carries only a `tab_id`.
- The browser resolves the tab's origin from
  `NavigationGrants::document(tab_id)` (the broker's own dial
  record), derives the `StorageKey`, and serves the operation on
  the profile's shared `StorageEngine` under a mutex. A tab
  with no recorded document fails closed.
- The renderer's blocking client runs on its own OS thread with
  a current-thread runtime, so synchronous script calls wait on
  a bounded channel without blocking the renderer's async page
  loop.
- `spiral-vortex::builtins::storage` owns the JS value/key
  conversions, request/transaction/cursor objects, and OPFS
  handle promises over a `StorageBackend` trait; the renderer
  adapts that trait to the wire protocol. `spiral-vortex` does
  not depend on `spiral-storage`.
- IndexedDB record values in the binding layer are JSON object
  text so inline `keyPath` and index extraction can read them in
  the engine; transactions apply atomically through
  `StorageEngine::idb_transaction` against a cloned database.

## Consequences

- The main IPC protocol is unchanged; storage keeps its own
  authentication and fail-closed partition binding.
- Engine and binding subset boundaries are documented in
  `docs/research/2026-12-storage-depth-2.md`; WPT storage
  harness subsets remain owned by M3-95.
- Persistent profiles persist storage through
  `storage.postcard` beside the history snapshot; ephemeral
  profiles never snapshot and scope every area to the tab
  session.
