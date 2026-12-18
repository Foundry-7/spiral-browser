---
id: M2-09
title: Storage suite and spiral-storage crate
status: done
branch: task/M2-09
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on:
  - M1-03
owns:
  - crates/spiral-storage/
  - Cargo.toml
  - Cargo.lock
  - crates/spiral-context/
accept:
  - "cargo test -p spiral-storage"
  - "just check"
---

# M2-09 — Storage suite and spiral-storage crate

New spiral-storage crate: origin-keyed storage with partitioning, quota and eviction, LocalStorage/SessionStorage, IndexedDB, OPFS (Cache Storage/Service Workers deferred until workers exist). Ephemeral/disposable-tab semantics from June packet 5.3.1 land here as a profile mode. Cookie jar proper lives in M2-10; durable-storage policy is defined here and consumed there.

## Result

New `spiral-storage` crate (`crates/spiral-storage/`) plus the shared
storage identity and durable-storage policy in `spiral-context`
(`crates/spiral-context/src/storage_key.rs`), wired into the workspace
(`Cargo.toml`, `Cargo.lock`).

What changed:

- `spiral-context`: `StorageKey` (origin plus optional top-level-site
  partition; first-party vs third-party keys never collide; serialise/
  parse round-trip) and `StorageDurability` (`Ephemeral` / `BestEffort`
  (default) / `Persistent`, with `allows_durable_storage`, `is_evictable`,
  `is_session_scoped`). This is the durable-storage policy M2-10's cookie
  jar consumes — it lives in `spiral-context` next to `Origin` so the jar
  and the storage engine share one definition. The navigation layer
  supplies the top-level site; no eTLD+1 approximation is baked in.
- `spiral-storage` engine (`src/engine.rs`): one partition per storage
  key with Local Storage + IndexedDB + OPFS under a unified quota pool
  (per-partition and total limits, `QuotaConfig` defaults 10 MiB /
  250 MiB / 5 MiB session area). Writes grow a partition atomically —
  a write that cannot fit after planned LRU eviction of whole
  best-effort partitions fails leaving prior data and other partitions
  untouched; persistent partitions are eviction-exempt. Recency uses a
  logical tick (deterministic, no wall clock). Session Storage is scoped
  by `(SessionId, StorageKey)` with its own quota, tab-duplication
  cloning (`duplicate_session`), and `estimate`/`usage_for` reporting.
- Profiles (`src/config.rs`): `Persistent` scopes the pool by storage
  key alone; `Ephemeral` (the disposable-tab profile) additionally
  scopes every area by session, refuses persistent durability and
  snapshots, and `end_session` destroys the session's data everywhere.
  Mis-scoped calls (session under persistent profile, none under
  ephemeral) are `InvalidState` errors, never silent.
- Web Storage: get/set/remove/clear/length/key(n) with WHATWG insertion
  order for both local and session areas, quota-atomic `set`.
- IndexedDB subset (`src/idb.rs`): databases with version open rules,
  out-of-line-keyed object stores, auto-increment generation (skips
  keys in use), spec key ordering (numbers < strings by UTF-16 code
  unit < arrays), key ranges, atomic `idb_put_many` batches, and
  `StorageError` variants carrying DOM exception names.
- OPFS subset (`src/opfs.rs`): per-partition directory/file tree,
  single-level and recursive directory creation, quota-atomic file
  writes, listing/stat, kind-checked removals, and path normalisation
  that rejects escaping the root or NUL bytes.
- Persistence is snapshot-based: `snapshot()` (postcard, format
  version 1) serialises the durable pool excluding ephemeral-classified
  partitions and session areas; `restore_snapshot()` validates version,
  keys, invariants, and quotas before replacing anything, so corrupt or
  oversized snapshots leave the engine unchanged. The ephemeral profile
  refuses both directions.
- Tests: 48 unit tests colocated in the storage modules (including
  three auto-increment-exhaustion regression tests from the fix
  round below), 6 colocated tests for the new `spiral-context`
  types, and 2 public-API integration tests in
  `crates/spiral-storage/tests/suite.rs`.

Commands run (each as its own call):

- `bash scripts/doctor.sh` — healthy.
- `cargo test -p spiral-storage` — first run: 45 unit tests passed,
  2 integration tests passed. Re-run after all fixes/formatting: again
  45 passed + 2 passed, 0 failed.
- `cargo fmt --all` — applied formatting to the new code.
- `cargo clippy --locked --workspace --all-targets -- -D warnings` —
  first run failed (derivable `Default` impl in `spiral-context`, then
  `unnecessary_map_or` and `useless_vec` in the new code); fixed each in
  place and re-ran to green (only pre-existing manifest warnings from
  other crates remain).
- `cargo fmt --all -- --check` — initially showed two formatting diffs
  in `opfs.rs`; fixed via `cargo fmt --all`.
- `just check` — ALL GREEN: fmt check, clippy `-D warnings`, full
  workspace test suite, workspace build, orphan-exports audit (20
  crates audited, `spiral-storage` OK with 14 symbols all wired,
  `spiral-context` OK), tool-coverage, and doc-drift (0 findings).

Decisions:

- Storage key + durability policy live in `spiral-context` (with
  `Origin`) rather than in `spiral-storage`, so M2-10's cookie jar can
  consume them without a new dependency direction; `spiral-storage`
  depends on `spiral-context` down-only.
- Unified per-partition quota across Local Storage / IndexedDB / OPFS
  (Storage Standard pool) instead of per-technology quotas; usage is
  accounted in stored bytes (UTF-8 lengths for strings), documented in
  the crate — browsers accounting UTF-16 code units is a recorded
  divergence, not a silent one.
- Eviction is whole-partition LRU and planned-before-applied: an
  unfittable write evicts nobody and writes nothing.
- Persistence is snapshot bytes, not file I/O: the browser process owns
  atomic on-disk writes; this crate owns the format, validation, and
  the ephemeral-profile refusal.

Left open (recorded, not claimed):

- JavaScript bindings (Vortex) for all areas: `localStorage`,
  `sessionStorage`, `indexedDB`, OPFS handles/streams are not yet
  reachable from script; the engine API above is their substrate.
- IndexedDB indexes, cursors, inline (`keyPath`) keys, and
  multi-request transaction objects are deferred; single ops are
  auto-commit units and `idb_put_many` is the atomic batch.
- Cache Storage and Service Workers storage remain deferred until
  workers exist, per the task text. The cookie jar proper is M2-10; it
  consumes `StorageKey`/`StorageDurability` from `spiral-context`.
- No WPT storage harness was run; no compliance percentage is claimed.
- Registrable-domain (public suffix) computation for the top-level site
  belongs to the navigation layer; `StorageKey::partitioned` takes the
  already-reduced site origin.

Fix round (PR #55 cross-vendor review, REQUEST CHANGES):

- Blocking finding fixed: the auto-increment key generator could
  loop forever after an explicit key at or beyond 2^64 (or `1e300`)
  was stored — the float-to-`u64` conversion saturated to
  `u64::MAX` and `saturating_add(1)` never advanced past the stored
  key, in both `peek_auto_key` and the `idb_put_many` simulation.
  Generated keys are now capped at the IndexedDB key-generator
  maximum 2^53 - 1 (`MAX_AUTO_INCREMENT_KEY` in
  `crates/spiral-storage/src/idb.rs`); past it, keyless puts return
  `StorageError::Constraint` (DOM `ConstraintError`, generator
  exhausted) instead of spinning. The counter advance after a
  stored key is centralised in `counter_after_key`/`note_key_used`
  (keys beyond the maximum park the counter at the exhausted
  sentinel rather than at a saturating `u64::MAX`), and the
  `idb_put_many` simulation advances its simulated counter after
  every resolved record so a batch mirrors sequential puts —
  including a huge explicit key followed by a keyless record in
  the same batch, which now fails atomically with nothing written.
- Regression tests colocated in `idb.rs`:
  `auto_increment_after_huge_explicit_key_errors_instead_of_hanging`
  (explicit 2^64 and `1e300`, then a keyless put),
  `auto_increment_after_huge_explicit_key_errors_instead_of_hanging_in_put_many`
  (keyless batch after a stored 2^64, and huge-then-keyless inside
  one atomic batch), and
  `auto_increment_generates_up_to_the_generator_maximum`
  (2^53 - 2 stored explicitly, 2^53 - 1 generated, the next keyless
  put exhausted). Counts are now 48 unit tests + 2 integration
  tests for the crate.
- Commands run in this fix round (each as its own call):
  `bash scripts/doctor.sh` — healthy.
  `cargo test -p spiral-storage` — 48 unit tests passed,
  2 integration tests passed, 0 failed (run before formatting and
  re-run after: same result).
  `cargo fmt --all` — applied; only
  `crates/spiral-storage/src/idb.rs` changed.
  `just check` — ALL GREEN: fmt check, clippy `-D warnings`, full
  workspace test suite (including the 48 + 2 storage tests),
  workspace build, orphan-exports audit (20 crates audited,
  `spiral-storage` OK with 14 symbols all wired), tool-coverage,
  and doc-drift (0 findings).
- The review's non-blocking suggestions (a size cap before
  snapshot decode in `restore_snapshot`, and the infallible
  `expect` style notes) were left unchanged in this fix round;
  only the blocking hang was in scope.

Fix round 2 (PR #55 cross-vendor re-review, REQUEST CHANGES):

- Blocking issue 1 fixed (`idb_put` quota delta in
  `crates/spiral-storage/src/idb.rs`): overwriting an existing
  record now charges only the value-length delta
  (`new - old`); the record's key size is charged only for a
  new record, matching `ObjectStore::usage()` and the
  whole-usage diffing in `idb_put_many`. A same-size overwrite
  therefore grows usage by zero: it no longer fails spuriously
  at a full per-partition quota and no longer evicts another
  partition from a full pool.
- Blocking issue 2 fixed (auto-increment generator, same
  file): `counter_after_key` now follows IndexedDB 3.0 §2.11 —
  `value = min(key, 2^53)`, floored, and if `value` is at or
  beyond the current counter the counter becomes `value + 1`.
  Fractional explicit keys therefore advance the generator
  (2.5 parks it at 3), non-finite keys leave it alone (stored
  keys are validated finite on write), `MAX_AUTO_INCREMENT_KEY`
  is corrected from 2^53 - 1 to 2^53 (the highest key the
  generator may produce; the counter may then sit at the
  2^53 + 1 exhausted sentinel), and the constant's doc comment
  is corrected accordingly (review nit). This supersedes the
  generator maximum stated in the fix round above: the
  existing `auto_increment_generates_up_to_the_generator_maximum`
  test now stores 2^53 - 1 explicitly, generates 2^53, and
  the next keyless put is exhausted. The huge-key hang fixes
  from the previous round are unchanged in behaviour (keys
  beyond 2^53 still park the counter at the sentinel).
- Regression tests colocated in `idb.rs`:
  `same_size_overwrite_fits_a_full_partition` (12-byte quota
  filled exactly; same-size overwrite succeeds with usage
  unchanged),
  `same_size_overwrite_in_full_pool_evicts_nobody` (per-partition
  and total quotas 24, two 12-byte partitions; overwriting A
  leaves B's usage and record intact), and
  `auto_increment_follows_spec_for_fractional_and_top_of_range_keys`
  (explicit 2.5 then keyless generates 3; explicit 2^53 - 1
  then keyless generates 2^53, then exhaustion). Counts are
  now 51 unit tests + 2 integration tests for the crate.
- Commands run in this fix round (each as its own call):
  `bash scripts/doctor.sh` — healthy.
  `cargo test -p spiral-storage` — first run: 49 passed,
  2 failed (the new pool/partition quota tests asserted 14
  accounted bytes; the correct figure is 12 — store name +
  key + value — so the test quotas were corrected to 12/24).
  Re-run after that correction: 51 unit tests passed,
  2 integration tests passed, 0 failed.
  `cargo fmt --all` — applied; only
  `crates/spiral-storage/src/idb.rs` changed.
  `just check` — ALL GREEN: fmt check, clippy `-D warnings`,
  full workspace test suite (including the 51 + 2 storage
  tests), workspace build, orphan-exports audit (20 crates
  audited, `spiral-storage` OK with 14 symbols all wired),
  tool-coverage, and doc-drift (0 findings).

