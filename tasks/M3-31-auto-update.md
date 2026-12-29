---
id: M3-31
title: Auto-update — signed manifests, staged install, rollback
status: claimed
branch: task/M3-31
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on:
  - M3-19
  - M3-21
  - M3-22
owns:
  - crates/spiral-browser/src/update/
  - crates/spiral-browser/src/lib.rs
  - crates/spiral-browser/src/main.rs
  - crates/spiral-browser/Cargo.toml
  - crates/spiral-browser/tests/auto_update.rs
  - docs/decisions/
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
fails its first-launch self-check. Updates are **off until the user
configures a source**: an update check is network egress and is
treated like it — user-visible source URL, no telemetry payload,
renderer and agent surfaces cannot trigger or influence an update.

**Scope:** macOS first (a signed `.app` bundle swapped on
restart). Windows and Linux apply paths are follow-up tasks that
reuse the verified manifest and staging code.

**Owner-gated:** this task installs executable code and needs a
signing key whose custody is an owner decision (AGENTS.md §6). The
implementation ADR, and each PR, needs the owner's review and
`owner:approved`; if custody cannot be settled the task sets
`status: blocked` rather than shipping unsigned or test-key
updates.

**Sequencing:** claimed after wave I-4 (STATE.md Next); it needs
the routed shell (M3-19), download placement (M3-21) and the
navigation security-policy client (M3-22). `owns:` is limited to
a new `update` module so it never blocks the integration waves.

**Planning-slice deviation (recorded):** PR #125 (2026-12-21)
authored `docs/product-feature-map.md`, ADR 0035, and the
`PLAN.md`/`gates/M3.md` pointers before this task was re-filed as
`todo` with the narrowed `owns:` above; those three paths are
deliberately outside `owns:` so this task never blocks the
integration waves.

## Integration sketch

- **Call path:** shell startup/settings → update checker in the
  browser process (`spiral-browser`) → confined fetch of the
  manifest from the configured source → signature verification →
  staged download to the profile update dir → apply-on-restart →
  first-launch self-check → keep or roll back.
- **Manifest rules (anti-replay):** each manifest carries the
  version, the artefact digest and an expiry; the checker refuses
  an expired manifest, a version not newer than the installed one
  (no downgrade, so a replayed old signed manifest does nothing),
  and any key not in the pinned key set. Key rotation is a signed
  statement by the current key, recorded in the implementation
  ADR.
- **Rollback is local only:** rollback restores the previous
  build kept on disk by the staging step; it never fetches an
  older version, so it cannot be used as a downgrade path.
- **Boundary crossed:** network → browser process (trusted) →
  filesystem install path. Renderer processes get no update API;
  page content cannot influence the manifest URL or signature.
- **Policy it must go through:** signature verification failure or
  unknown signer refuses the update outright (fail-closed, same
  posture as ADR 0017 navigation egress); the manifest and
  artefact are fetched with the **confined** client (the agent
  download policy from M3-21: no loopback or private addresses,
  per-hop redirect checks), never the unconfined user-download
  client, and placed without clobbering; every check/fetch outcome
  is surfaced in settings with the source URL shown.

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
