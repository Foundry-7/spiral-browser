# M3-10 — Storage depth 2: JS bindings and IndexedDB completeness

- **Task:** M3-10 (wave after 2026-12-31).
- **Scope:** script-driven `localStorage`, `sessionStorage`,
  `indexedDB`, and OPFS/`navigator.storage` in the windowed
  shell, plus IndexedDB indexes, cursors, inline `keyPath`
  keys, and multi-request atomic transactions.

## Architecture

Page script runs in the renderer (M3-24). Storage operations go
through a dedicated **page storage channel** (ADR 0055) rather
than the main `IPCMessage` transport, because page storage APIs
are synchronous inside Vortex script execution while the main
transport is an async message loop:

1. `spiral-vortex::builtins::storage` installs the script surface
   over a `StorageBackend` trait, converting JS values, keys,
   ranges, requests, cursors, and OPFS handles.
2. `spiral-browser::storage_ipc::RendererStorageBackend` maps
   that trait onto framed `StorageOp`/`StorageReply` messages
   and blocks the script thread while its worker thread talks to
   the browser process.
3. The browser spawns one storage listener per renderer beside
   the main IPC and broker endpoints (`--storage`,
   `--storage-token`), grants the socket/pipe through the
   sandbox profile, checks the per-spawn token, and serves each
   request against the profile's `StorageEngine`.
4. **Partition identity is browser-owned:** the server resolves
   the tab's origin from `NavigationGrants::document(tab_id)`
   (the browser's own broker dial record) and derives the
   `StorageKey`; a renderer-supplied origin is never accepted.
   The persistent profile root keeps `storage.postcard` beside
   `history.postcard`; the ephemeral profile scopes every area
   by tab session and never snapshots.

## Engine depth (`spiral-storage`)

- **Inline `keyPath` keys:** object stores may carry a
  dot-separated `keyPath`. Record values for inline/indexed
  stores are JSON object text; keys are extracted from that
  path, explicit keys are rejected for inline stores, and
  auto-increment inline stores inject the generated key into
  the JSON object.
- **Secondary indexes:** `IdbIndexOptions` (`keyPath`, `unique`,
  `multiEntry`); create/delete/list, unique constraints enforced
  on single puts, batches, and transactions, index queries
  (`get`, `getKey`, `getAll`, `count`), and index-backed cursor
  snapshots.
- **Cursors:** store and index cursors with `Next`/`NextUnique`/
  `Prev`/`PrevUnique`, key-only cursors, continue-by-count,
  delete-current-record, and close. Cursor snapshots are backed
  by live engine handles; snapshot restore clears them.
- **Multi-request transactions:** `idb_transaction` applies a
  request list against a cloned database (put/add/get/getAll/
  getAllKeys/count/delete/clear/cursor/index operations), checks
  quota once on the net delta, and swaps the result in only if
  every request succeeds.
- Snapshot format bumped to version 2 for the new store
  definitions; validation now checks inline and index key paths.

## JavaScript surface (`spiral-vortex`)

- `localStorage` / `sessionStorage`: `getItem`, `setItem`,
  `removeItem`, `clear`, `key`, `length`, and Proxy-backed named
  property get/set/has/delete (`localStorage.theme = 'dark'`).
- `indexedDB`: `open` (with `onupgradeneeded` before `onsuccess`),
  `deleteDatabase`, `databases`; databases expose
  `createObjectStore`/`deleteObjectStore`/`transaction`/`close`
  and `objectStoreNames`; object stores expose `put`/`add`/`get`/
  `getAll`/`getAllKeys`/`count`/`delete`/`clear`/`index`/
  `openCursor`/`openKeyCursor`; indexes expose `get`/`getAll`/
  `getAllKeys`/`count`/`openCursor`/`openKeyCursor`; requests and
  transactions expose `result`, `error`, `readyState`, and `on*`
  handlers; `IDBKeyRange` exposes `only`/`lowerBound`/`upperBound`/
  `bound`.
- OPFS / `navigator.storage`: `getDirectory`, `estimate`,
  `persist`, `persisted`; directory handles (`getDirectoryHandle`,
  `getFileHandle`, `removeEntry`), file handles (`getFile`,
  `createWritable`, `createSyncAccessHandle`), writable streams
  (`write`, `close`, `abort`), File objects (`name`, `size`,
  `text`, `arrayBuffer`).

## Documented subset boundaries

- IndexedDB values are JSON-representable (no Blob/File/Date/Map
  structured clone); stores with inline/index key paths require
  JSON object values.
- Transactions auto-commit at the next microtask boundary;
  requests are collected synchronously and committed as one
  atomic backend transaction. `addEventListener` is not
  exposed on requests/transactions (only `on*` properties).
- OPFS writes buffer in `createWritable()` until `close()`;
  there is no `ReadableStream`/`Blob` implementation (byte arrays
  and strings only, matching the engine's existing binary
  convention).
- WPT storage harness subsets are not landed here; they are
  owned by `tasks/M3-95-remaining-wpt-harnesses.md`.

## Verification

- `cargo test -p spiral-storage` — 60 unit + 2 integration tests
  pass, including new inline-keyPath, index, transaction-atomicity,
  and cursor tests.
- `cargo test -p spiral-vortex --lib storage` — 4 binding tests
  pass (Web Storage, IndexedDB upgrade/transaction surface, OPFS
  handles/writable, storage manager promises).
- `cargo test -p spiral-browser --test page_storage` — 1 test
  passes: page script writes `localStorage`, reload reads it back
  through the renderer/browser storage channel, and a second
  loopback origin sees none.
- `just check` — ALL GREEN (see task Result).
