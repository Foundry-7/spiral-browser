---
id: M3-102
title: Remove the RUSTSEC-2026-0724 zbus deny ignore when the keyring chain allows zbus 6
status: done
branch: orchestrator/deny-advisories-1231
agent: deepseek/deepseek-flash
depends_on: []
owns:
  - deny.toml
  - Cargo.lock
  - crates/spiral-agent/Cargo.toml
  - Cargo.toml
  - tasks/M3-102-remove-zbus-deny-ignore.md
  - CHANGELOG.md
accept:
  - "cargo deny check advisories"
  - "! grep -q RUSTSEC-2026-0724 deny.toml"
  - "just check"
---

# M3-102 — Remove the RUSTSEC-2026-0724 zbus deny ignore

`deny.toml` carries a justified ignore for
RUSTSEC-2026-0724 (zbus 5.x stops reading a D-Bus
connection on an unknown header field; fixed in zbus 6).
The ignore exists because no patched 5.x exists and the
two dependents — `secret-service` 5.2.0 and
`zbus-secret-service-keyring-store` 1.0.1 — require
`zbus ^5`. This task owns the exit: when the keyring
chain (keyring v4 → secret-service/keyring-store) admits
zbus 6, upgrade it (or replace the store), delete the
ignore, and prove `cargo deny check advisories` passes
with the ignore gone. Trigger: an upstream keyring or
secret-service release allowing zbus 6 — recheck at claim
time; until then this stays todo by design (the ignore's
in-file comment is the risk acceptance record).

On Linux the vault does reach the Secret Service
store through keyring, so this is a real (if narrow:
local-peer DoS on credential access) exposure being
carried, not a dead dependency — see the ignore's
justification in `deny.toml`.

## Reachability

`cargo deny check` (CI `deny` job) passes with no
RUSTSEC-2026-0724 ignore entry; `spiral-agent` vault
tests stay green on the upgraded chain.

## Result

Done 2026-12-31 by the advisory-cleanup glue PR (earlier than the zbus 6
trigger): the keyring chain's patched 5.x releases fix the advisory without
needing zbus 6. `cargo update -p zbus -p zvariant` moved zbus/zbus_macros
5.19.1 → 5.19.2 and zvariant/zvariant_utils to 5.15.2/4.2.1 (clearing
RUSTSEC-2026-0724, RUSTSEC-2026-0740 and RUSTSEC-2026-0741); the stale
RUSTSEC-2026-0724 ignore entry and its comment were deleted from `deny.toml`.

Commands: `cargo deny check advisories` (with the separate M3-133
eventsource-stream ignore in place) — passes, no advisories detected;
`! grep -q RUSTSEC-2026-0724 deny.toml` — passes; `cargo test -p spiral-agent`
and `just check` — green (recorded in the glue PR).
