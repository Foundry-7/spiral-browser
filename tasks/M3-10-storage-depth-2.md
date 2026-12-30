---
id: M3-10
title: Storage depth 2 — JS bindings and IndexedDB completeness
status: done
branch: task/M3-10
agent: opencode/openrouter/~deepseek/deepseek-flash-latest
depends_on:
  - M2-09
  - M3-24
owns:
  - crates/spiral-storage/
  - crates/spiral-vortex/
  - crates/spiral-browser/
  - docs/research/
  - docs/decisions/
  - tasks/M3-10-storage-depth-2.md
accept:
  - "cargo test -p spiral-browser --test page_storage"
  - "just check"
---

# M3-10 — Storage depth 2 — JS bindings and IndexedDB completeness

JS bindings for the M2-09 storage suite (localStorage, sessionStorage, indexedDB, OPFS from script) and IndexedDB depth: indexes, cursors, inline keyPath keys, multi-request transactions. Exit: script-driven storage works in the windowed shell with the M3-06 storage harness subsets green.

## Reachability

Page script (M3-24) → Vortex storage bindings
(`crates/spiral-vortex/src/builtins/storage.rs`) →
`RendererStorageBackend` (`crates/spiral-browser/src/storage_ipc.rs`)
→ per-renderer storage socket with per-spawn token → browser
storage server in `RendererHost`
(`crates/spiral-browser/src/renderer_host.rs`) resolving the
tab's origin from the browser's own `NavigationGrants` broker
record (never a renderer claim) → the profile's origin-partitioned
`StorageEngine` (`crates/spiral-storage`). `page_storage.rs`
writes `localStorage` from one page load, reads it back after a
reload, and shows a second origin (different loopback port)
cannot see it. Persistent profiles snapshot to
`storage.postcard` beside the history snapshot; ephemeral
profiles scope every area by tab session and never snapshot.

## Result

Done 2026-12-31. Design, subset boundaries and method are in
`docs/research/2026-12-storage-depth-2.md`; decision in
`docs/decisions/0055-page-storage-bindings.md`.

What changed:

- **`spiral-storage` IndexedDB depth (`src/idb.rs`,
  `src/engine.rs`, `src/lib.rs`):** inline dot-separated
  `keyPath` stores (JSON record values; explicit keys rejected;
  auto-increment injects the generated key), secondary indexes
  (create/delete/list, `unique`, `multiEntry`, ordered queries,
  unique constraints enforced on puts/batches/transactions),
  directional store/index cursors (Next/NextUnique/Prev/
  PrevUnique, key-only, continue-by-count, delete-current,
  close), and atomic multi-request transactions
  (`idb_transaction` applies against a cloned database and
  swaps in only on full success). Snapshot format bumped to v2;
  restore clears process-local cursor handles. Added 4 colocated
  engine tests (60 unit + 2 integration total).
- **`spiral-vortex` bindings (`src/builtins/storage.rs`,
  `src/builtins/json.rs`, `src/runtime/mod.rs`):** installs
  `localStorage`/`sessionStorage` (methods + `length` + Proxy
  named-property get/set/has/delete), `indexedDB` (`open` with
  `onupgradeneeded`→`onsuccess`, `deleteDatabase`, `databases`,
  databases/object stores/transactions/indexes/requests/cursors,
  `IDBKeyRange`), and `navigator.storage`/OPFS
  (`getDirectory`, `estimate`, `persist`, `persisted`; directory,
  file, writable and sync-access handles; File `text`/
  `arrayBuffer`) over a `StorageBackend` trait implemented by
  the renderer. 4 colocated binding tests.
- **`spiral-browser` browser mediation (`src/storage_ipc.rs`,
  `src/renderer_host.rs`, `src/window.rs`,
  `src/bin/spiral-renderer.rs`):** dedicated per-renderer storage
  channel (`--storage`, `--storage-token`) served in the browser
  process against the shared profile `StorageEngine`; origin and
  partition decided from `NavigationGrants::document(tab_id)`
  (fail closed when absent); persistent snapshot load/save in
  `storage.postcard`; ephemeral profile wired from the shell;
  renderer adapter implements the Vortex backend over the
  blocking client. `tests/page_storage.rs` is the integration
  proof.

Commands run (each as its own call):

- `bash scripts/doctor.sh` — healthy.
- `cargo test -p spiral-storage` — 60 unit + 2 integration
  tests passed, 0 failed (includes new inline keyPath, index,
  transaction, cursor tests).
- `cargo test -p spiral-vortex --lib storage` — 4 passed,
  0 failed.
- `cargo test -p spiral-browser --test page_storage` — 1 passed,
  0 failed.
- `cargo clippy -p spiral-storage -p spiral-vortex -p spiral-browser --all-targets -- -D warnings`
  — green after fixing host_worker argument count and a constant
  assertion lint.
- `cargo fmt --all` — applied.
- `bash scripts/audit-orphan-exports.sh` — OK, 0 orphan exports
  across 23 crates.
- `bash scripts/audit-doc-drift.sh` — OK, 0 findings.
- `just check` — ALL GREEN (fmt, clippy `-D warnings`, full
  workspace tests, build, orphan-exports, tool-coverage,
  doc-drift).

Documented subset boundaries (not stubs; each refuses or behaves
by name in the binding layer): IndexedDB values are
JSON-representable (no Blob/File/Date/Map structured clone);
transactions auto-commit at the next microtask boundary and
requests/transactions expose `on*` properties (no
`addEventListener`); OPFS writable streams buffer until `close()`
and use the engine's byte-array/string convention instead of
`ReadableStream`/`Blob`.

Left over → `tasks/M3-95-remaining-wpt-harnesses.md`: WPT storage
harness subsets (M3-06 deferral) are not landed here; no storage
compliance percentage is claimed. No other leftovers.
