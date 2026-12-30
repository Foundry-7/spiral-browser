---
id: M3-133
title: Remove the RUSTSEC-2026-0733 eventsource-stream BOM ignore when a fixed release lands
status: todo
branch:
agent:
depends_on: []
owns:
  - deny.toml
  - Cargo.lock
  - Cargo.toml
  - crates/spiral-agent/Cargo.toml
  - crates/spiral-agent/src/provider.rs
  - tasks/M3-133-eventsource-stream-bom-ignore.md
  - CHANGELOG.md
accept:
  - "cargo deny check advisories"
  - "! grep -q RUSTSEC-2026-0733 deny.toml"
  - "cargo test -p spiral-agent provider"
  - "just check"
---

# M3-133 — Remove the RUSTSEC-2026-0733 eventsource-stream ignore

`eventsource-stream` 0.2.3 slices the first chunk at byte index 1 when it
starts with U+FEFF, panicking on a leading UTF-8 BOM; the advisory reports
no release contains the fix. `spiral-agent` mitigates this in
`provider.rs::strip_leading_utf8_bom` (buffers the BOM across chunk
boundaries before `eventsource()`), and `deny.toml` carries a reasoned
ignore for the unfixed crate.

Trigger: a fixed `eventsource-stream` release is published — recheck at
claim time; remove the ignore, upgrade `Cargo.toml`/`Cargo.lock`, then
remove or simplify the BOM shim if the release handles a split BOM
correctly, and prove `cargo deny check advisories` passes without the
ignore while provider streaming tests stay green. Until a fixed release
exists this stays todo by design (`deny.toml` records the risk acceptance).

## Reachability

`cargo deny check advisories` passes with no RUSTSEC-2026-0733 ignore and
`spiral-agent` provider streaming tests stay green on the upgraded crate;
`spiral-agent` SSE streams still strip a BOM split across chunks.

## Result

_Not started._
