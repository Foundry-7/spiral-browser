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

Fix round 2026-12-31 (PR #232 review + CI):

- **Cursor handle partition binding (review blocking issue 1):**
  `StorageEngine::idb_cursor_continue`,
  `idb_cursor_delete` and `idb_cursor_close` now take the caller's
  `session` and `StorageKey`, resolve the caller's pool key first,
  and refuse a handle owned by another partition (as `NotFound`,
  non-enumerating; no position advance, record deletion or handle
  close). `storage_ipc.rs` passes the resolved `pool_session` and
  `storage_key`. Regression tests:
  `idb::tests::cursors_iterate_directions_and_delete_current` opens
  as one origin and proves another origin cannot
  continue/delete/close it; new
  `storage_ipc::tests::cursor_handles_are_bound_to_the_callers_partition`
  drives `execute_op` with two `NavigationGrants` documents (victim
  tab 1, attacker tab 2) and proves attach-by-handle fails and the
  victim's cursor and record remain intact.
- **CI `test-linux` failure (`permission_prompt_takes_deliberate_answers_only`,
  `DirectoryNotEmpty`):** `ShellApp` now stores the renderer-host
  worker `JoinHandle` and its `Drop` closes `host_cmd` before
  joining the thread, so shutdown work such as `persist_storage()`
  finishes before the caller touches the profile directory (the
  temporary `open()` in that test was racing its worker's
  `storage.postcard` write against `remove_dir_all`). This also
  makes worker shutdown deterministic for every shell user.

Fix-round commands run (each as its own call):

- `cargo test -p spiral-storage` — 60 unit + 2 integration passed,
  0 failed.
- `cargo test -p spiral-vortex --lib storage` — 4 passed, 0 failed.
- `cargo test -p spiral-browser --lib storage_ipc` — 3 passed,
  0 failed.
- `cargo test -p spiral-browser --lib window::tests::permission_prompt_takes_deliberate_answers_only`
  — 1 passed, 0 failed.
- `cargo test -p spiral-browser --test page_storage` — 1 passed,
  0 failed.
- `cargo fmt --all` — applied (the first `just check` stopped at
  `cargo fmt --check` on the new test formatting; re-run below).
- `just check` — ALL GREEN (fmt, clippy `-D warnings`, full
  workspace tests, build, orphan-exports, tool-coverage,
  doc-drift).

Fix round 2 (CI deny, 2026-12-31):

- **Blocked on CI `deny` (CI 52789721887):** the advisory database
  refresh surfaced three root RustSec advisories and made the
  `RUSTSEC-2026-0724` ignore stale:
  `RUSTSEC-2026-0733` (`eventsource-stream` 0.2.3 via
  `spiral-agent`; no safe upstream release), `RUSTSEC-2026-0740`
  (`zbus` 5.19.1 via `keyring`; needs zbus 5.19.2) and
  `RUSTSEC-2026-0741` (`zvariant` 5.15.1 via `zbus`; needs
  zvariant 5.15.2). The fix needs `deny.toml`,
  `crates/spiral-agent/Cargo.toml`, `crates/spiral-agent/src/provider.rs`
  and root `Cargo.toml` — none in this task's `owns:` — so no
  M3-10-owned code change can clear the failure. It is already
  fixed on `origin/orchestrator/deny-advisories-1231` (commit
  `e12105e`, `fix(deps): clear root RustSec advisories and widen
  M3-128 owns`), which updates zbus/zvariant, adds the
  BOM-stripping shim in `spiral-agent`, records the reasoned
  `M3-133` ignore for `eventsource-stream`, and closes `M3-102`.
- **Next action:** land the root `deny-advisories` fix on `main`
  (or merge `main` into this branch after it lands), then re-run
  CI `deny` and restore `status: done`; no storage code change is
  needed. The M3-10 accept gates are still green on this head.

Fix-round 2 commands run (each as its own call):

- `bash scripts/doctor.sh` — healthy.
- `cargo deny check advisories` — FAILED: the three vulnerabilities
  above plus the stale `RUSTSEC-2026-0724` ignore warning
  (`advisories FAILED`); confirms the failure is the root advisory
  database refresh, not M3-10 code.
- `cargo test -p spiral-browser --test page_storage` — 1 passed,
  0 failed.
- `just check` — ALL GREEN (fmt, clippy `-D warnings`, full
  workspace tests, build, orphan-exports, tool-coverage,
  doc-drift).

Fix round 3 (review-bot blockers and docs audit, 2026-12-31):

- **Storage snapshot moved out of the renderer-writable root
  (blocker 1):** `RendererHost::new` no longer derives
  `storage.postcard` from `profile_dir`; the shell passes
  `config.history_dir` through the new
  `RendererHost::set_storage_profile_root`, while renderers keep
  only the `renderer/` HSTS directory. The confined probe now
  attempts to read and replace the browser-only snapshot, and
  `renderer_host_confined` proves both fail (read on Unix; write on
  every platform) with the snapshot unchanged. New window test
  `storage_snapshot_lives_outside_the_renderer_profile_directory`
  pins the shell wiring.
- **Atomic IndexedDB upgrades (blocker 2):**
  `StorageBackend::idb_version`/`idb_upgrade` stage version and
  schema changes in the binding (`createObjectStore`,
  `deleteObjectStore`, `createIndex`, `deleteIndex` collect into an
  `UpgradeStage`) and commit once after `onupgradeneeded` succeeds.
  On handler or commit failure nothing commits and no `onsuccess`
  fires (a throwing handler fires `onerror` with `AbortError`; a
  commit failure fires `onerror` with the backend DOM error);
  `StorageEngine::idb_upgrade` applies schema ops to a cloned
  database and commits only after capacity checks. StorageOp wire
  changed `IdbOpen` → `IdbVersion`/`IdbUpgrade` with `IdbSchemaOp`.
  Regressions: vortex
  `failed_upgrade_rolls_back_version_and_schema` (throwing upgrade
  leaves no database and a retry starts clean) and storage
  `upgrade_applies_atomically_and_rolls_back_on_failure`.
- **Readonly transactions and versionchange (blocker 3):** `TxState`
  and `CursorState` carry `TxMode`; `put`/`add`/`delete`/`clear` and
  `cursor.delete()` reject with `ReadOnlyError` in readonly
  transactions, and `db.transaction(..., 'versionchange')` is
  rejected with `TypeError` outside a running upgrade (reserved for
  upgrades). Regression:
  `readonly_transactions_reject_mutations_and_reserve_versionchange`
  checks every mutation, the cursor delete and that only the
  readwrite put reaches the backend.
- **OPFS sync-access bounds (blocker 4):**
  `parse_opfs_offset` rejects non-finite, negative, fractional and
  out-of-range offsets/sizes; read/write use checked addition; write
  and truncate check `opfs_stat` size growth against
  `estimate().quota` before resizing, refusing with
  `QuotaExceededError`. Regression:
  `opfs_sync_offsets_reject_malformed_and_over_quota` covers
  `-1`/`NaN`/`Infinity`/`0.5`/`1e300`/quota-exceeding offsets,
  malformed read/truncate, and an unchanged 3-byte file.
- **Status restored to `done`** so the product-feature-map docs
  audit passes; root deny advisories were merged via main (PR #235).

Fix-round 3 commands run (each as its own call):

- `bash scripts/doctor.sh` — healthy.
- `cargo test -p spiral-vortex --lib storage` — 7 passed, 0 failed.
- `cargo test -p spiral-storage` — 61 unit + 2 integration passed,
  0 failed.
- `cargo test -p spiral-browser --lib storage_ipc` — 3 passed,
  0 failed.
- `cargo test -p spiral-browser --test renderer_host_confined` — 1
  passed, 0 failed.
- `cargo test -p spiral-browser --lib window::tests::storage_snapshot_lives_outside_the_renderer_profile_directory`
  — 1 passed, 0 failed.
- `cargo test -p spiral-browser --test page_storage` — 1 passed,
  0 failed.
- `cargo fmt --all` — applied.
- `just check` — ALL GREEN (fmt, clippy `-D warnings`, full
  workspace tests, build, orphan-exports, tool-coverage,
  doc-drift).
