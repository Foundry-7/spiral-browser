---
id: M0-04
title: Migrate IPC serialisation off unmaintained bincode 1.x
status: done
branch: task/M0-04
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on:
  - M0-03
owns:
  - Cargo.toml
  - Cargo.lock
  - crates/spiral-core/
  - crates/spiral-ipc/
  - deny.toml
accept:
  - "cargo deny check"
  - "cargo test -p spiral-ipc -p spiral-core"
  - "just check"
---

# M0-04 — Migrate IPC serialisation off bincode 1.x

RUSTSEC-2025-0141: the bincode team ceased development permanently
(2026-12-16 audit, via `cargo deny`). Version 1.3.3 is declared complete
by upstream, so this is a maintenance migration, not a vulnerability
patch. Call sites: `bincode::serialize`/`deserialize` in
`crates/spiral-core/src/lib.rs` (tests) and
`crates/spiral-ipc/src/lib.rs` (framing + transports). Evaluate bincode
2 (`bincode::encode_to_vec`/`decode_from_slice` with a config) against
postcard; either way, remove the time-boxed ignore in `deny.toml`
(expiry 2027-06-16) in the same PR.

## Deliverable shape (binding)

- **Codec choice.** Migrate to bincode 2 (preferred: closest
  semantics to v1, serde derives already in place) or postcard,
  recording the choice and rationale in the Result. Either way the
  workspace no longer selects bincode 1.x, no crate pulls it
  transitively (`cargo tree` shows none), and no v1 call sites
  (`bincode::serialize` / `bincode::deserialize`) remain anywhere
  in `crates/spiral-core/src` or `crates/spiral-ipc/src`
  (grep-verifiable).
- **Deny ignore removed.** The `RUSTSEC-2025-0141` entry in
  `deny.toml` is deleted in the same PR and `cargo deny check`
  passes without it. No other deny entries are touched.
- **Framing invariants preserved.** The u32 length-prefixed
  framing, bounds-checking the length before deserialising, the
  64 MiB transport cap, and truncation/corruption surfacing as
  errors (never panics) all survive the codec swap; existing
  round-trip and truncation tests stay green under the new codec.
  Byte-level wire-format changes are acceptable: IPC is internal
  to a single build with no shipped interop.
- **`spiral-core` dep hygiene.** Core's bincode use is test-only
  today: migrate those tests to the new codec, and if the library
  itself needs no codec, drop the dependency from `spiral-core`
  (or demote to dev-dependency) rather than carrying it unused.
- All scratch stays inside the worktree under `.agent/`; never /tmp.

## Result

**Codec choice: postcard 1.2.0, not bincode 2.** The first attempt
migrated to bincode 2.0.1 (`bincode::serde::encode_to_vec` /
`decode_from_slice` with `config::standard()`), and the tests passed,
but `cargo deny check` then failed with
`error[unmaintained]: Bincode is unmaintained` on bincode 2.0.1.
RUSTSEC-2025-0141 affects every bincode version (`>= 0.0.0-0`, no
patched versions), so the binding requirement that the deny ignore be
deleted *and* `cargo deny check` pass without it cannot be met by any
bincode release. Postcard is the task's named alternative (and one of
the advisory's listed replacements); its serde flavour keeps the
existing `Serialize`/`Deserialize` derives, supports the `f32` fields
in `IPCMessage` (fixed-width little-endian), and needs no code
generation. Workspace dep is
`postcard = { version = "1", default-features = false, features = ["alloc"] }`
— default features are avoided because postcard's default `heapless`
feature pins heapless 0.7 (RUSTSEC-2026-0575, per postcard's own docs);
the lockfile gains only `postcard`, `cobs` and `embedded-io`.

Changes (all inside `owns:`):

- `Cargo.toml`: `bincode = "1"` replaced by the postcard workspace dep.
- `crates/spiral-ipc/Cargo.toml`: depends on postcard instead of bincode.
- `crates/spiral-ipc/src/lib.rs`: new private `encode_payload` /
  `decode_payload` helpers (`postcard::to_allocvec` /
  `take_from_bytes`, errors mapped to `Error::Serialization`, never
  panics) used by `encode_message`, `decode_message` and both
  transports' `recv`. Framing invariants preserved: u32 LE length
  prefix, length bounds-checked against available bytes before
  deserialising in `decode_message`, 64 MiB cap unchanged in the Unix
  and named-pipe receive paths. Two hardening details in the touched
  code: the payload length is checked-converted to `u32` instead of
  cast, and trailing bytes inside the declared payload length are
  rejected. New colocated test
  `decode_trailing_bytes_in_payload_errors`; the byte-comparison test
  now uses `encode_payload`.
- `crates/spiral-core/Cargo.toml`: postcard demoted from
  `[dependencies]` to `[dev-dependencies]` — the library itself needs
  no codec (its use was test-only).
- `crates/spiral-core/src/lib.rs`: tests migrated to
  `postcard::to_allocvec` / `from_bytes`
  (`browser_config_postcard_round_trip` renamed accordingly).
- `deny.toml`: the `RUSTSEC-2025-0141` ignore entry deleted; no other
  deny entries touched.
- `Cargo.lock`: bincode 1.3.3 removed; postcard 1.2.0 (+ `cobs`,
  `embedded-io`) added. No other version bumps.

Wire-format note: postcard varints differ from bincode's, so frames
are not byte-compatible with the old format. Per the task this is
acceptable — IPC is internal to a single build.

Commands run (each as its own call) and outcomes:

- `bash scripts/doctor.sh` → healthy.
- `cargo tree -i bincode` (before) → bincode v1.3.3 via `spiral-core`
  and `spiral-ipc` only.
- (bincode 2 attempt) `cargo test -p spiral-ipc -p spiral-core` →
  passed; `cargo deny check` → **failed**,
  `error[unmaintained]: Bincode is unmaintained` for bincode 2.0.1 —
  the evidence for pivoting to postcard.
- `cargo test -p spiral-ipc -p spiral-core` (postcard) → passed:
  spiral-core 18 unit + 3 integration, spiral-ipc 17 unit + 1
  integration, 0 failed (re-run after `cargo fmt`, still exit 0).
- `cargo deny check` (postcard, ignore removed) → exit 0; only
  pre-existing warnings (duplicate-version and license-not-encountered).
- `cargo tree -i bincode` (after) → exit 101,
  `package ID specification 'bincode' did not match any packages`
  (bincode absent from the workspace graph entirely);
  `cargo tree -i postcard` → postcard v1.2.0.
- grep for `bincode::serialize` / `bincode::deserialize` and for
  `bincode` in `crates/spiral-core/src` + `crates/spiral-ipc/src` →
  no matches.
- `cargo fmt` → clean.
- `just check` → exit 0 (fmt, clippy, full workspace tests, build,
  orphan-exports audit, doc-drift audit).

Left open (all outside this task's `owns:`):

- `docs/architecture.md` still describes the framing as bincode
  (2 mentions); doc-drift audit passes, but the text should be updated
  by a docs-owning task.
- Isolated lockfiles under `tests/parser-wpt/`, `tests/test262-smoke/`
  and `crates/spiral-fmt/fuzz/` still pin bincode 1.x in their own
  (non-workspace) graphs; the workspace graph and `cargo deny` are
  clean.
- The Windows named-pipe path is `#[cfg(windows)]` and is not
  compile-checked on this macOS runner; it now calls the same shared
  `decode_payload` helper as the tested Unix path.
