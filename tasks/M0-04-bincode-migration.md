---
id: M0-04
title: Migrate IPC serialisation off unmaintained bincode 1.x
status: todo
branch:
agent:
depends_on:
  - M0-03
owns:
  - Cargo.toml
  - Cargo.lock
  - crates/spiral-core/
  - crates/spiral-ipc/
  - deny.toml
accept:
  - "bincode workspace dep is 2.x (or postcard) with the v1 API fully removed from spiral-core/spiral-ipc"
  - "cargo deny check passes with no RUSTSEC-2025-0141 ignore entry"
  - "IPC round-trip and truncation tests green"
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
