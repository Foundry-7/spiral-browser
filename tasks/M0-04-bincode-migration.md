---
id: M0-04
title: Migrate IPC serialisation off unmaintained bincode 1.x
status: claimed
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
