---
id: M3-31
title: Auto-update — signed manifests, staged install, rollback
status: claimed
branch: task/M3-31
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on:
  - M3-01
owns:
  - crates/spiral-browser/
  - docs/decisions/
  - docs/product-feature-map.md
  - PLAN.md
  - gates/M3.md
  - tasks/M3-31-auto-update.md
accept:
  - "cargo test -p spiral-browser --test auto_update"
  - "bash scripts/audit-doc-drift.sh"
  - "just check"
---

# M3-31 — Auto-update (signed manifests, staged install, rollback)

Gate M3 (`gates/M3.md`) lists auto-update as an exit criterion
("sandboxed, auto-updated") and requires it ticketed or waived
before M3 closes; `docs/product-feature-map.md` §9 records the
direction. Exit: the windowed shell can check a user-configured,
signed update manifest, verify its signature with a vetted crate
before staging anything, stage the update without executing
unsigned code, apply it on restart, and roll back if the new build
fails its first-launch self-check. Updates are off until a source
is configured (or the check cadence is infrequent and disclosed in
settings) — the check is network egress and is treated like it:
user-visible source URL, no telemetry payload, renderer/agent
surfaces cannot trigger or influence an update.

## Integration sketch

- **Call path:** shell startup/settings → update checker in the
  browser process (`spiral-browser`) → confined fetch of the
  manifest from the configured source → signature verification →
  staged download to the profile update dir → apply-on-restart →
  first-launch self-check → keep or roll back.
- **Boundary crossed:** network → browser process (trusted) →
  filesystem install path. Renderer processes get no update API;
  page content cannot influence the manifest URL or signature.
- **Policy it must go through:** signature verification failure or
  unknown signer refuses the update outright (fail-closed, same
  posture as ADR 0017 navigation egress); downloads follow the
  confinement rules of M3-21; every check/fetch outcome is
  surfaced in settings with the source URL shown.

## Reachability

`spiral-browser` binary (`--window` shell) → settings surface →
update checker → staged apply on next launch. Signing-key custody
and the release pipeline that produces manifests are owner
operations recorded in the implementation ADR this task writes
before code; if key custody cannot be settled inside this task's
`owns:`, the task stops and records the blocker rather than
shipping unsigned updates.

## Result

_Not started._
