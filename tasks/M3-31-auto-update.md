---
id: M3-31
title: Auto-update — signed manifests, staged install, rollback
status: done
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

`spiral-browser` binary (`--window` shell and the
`--update-configure` / `--update-status` / `--update-check`
modes in `main.rs`) → update checker in the browser process
(`spiral_browser::update`, confined client) → signature
verification → staged bundle under `<profile>/updates` →
bundle swap by the `--window` startup preflight on the next
launch → first-launch self-check → commit or local rollback.
Renderer and agent/MCP surfaces have no path to this module.
Trust-anchor provisioning (the compiled-in pinned keys, set
from `SPIRAL_UPDATE_PINNED_KEYS` at build time) is the
release job's step, owned by M3-121; until it lands,
production builds pin no keys and every check refuses
(fail closed, ADR 0051).

## Result

Implemented ADR 0051 (`docs/decisions/0051-auto-update-signing.md`):
a new `crates/spiral-browser/src/update/` module (manifest
verification, confined fetch, bundle extraction, checker,
state, startup preflight) wired into `lib.rs` re-exports and
`main.rs` (`--update-status`, `--update-configure`,
`--update-check`, `--window` preflight), plus the hermetic
gate suite `crates/spiral-browser/tests/auto_update.rs`.

What it does, per the integration sketch: a user-configured
source (off until configured, shown verbatim in the settings
view) serves an Ed25519-signed manifest; verification
(unknown signer, bad signature, expiry, downgrade/replay)
refuses before anything is staged; manifest and artefact
fetch through the egress-confined client with size caps;
the artefact's length and SHA-256 must match the signed
manifest before a link-free, single-bundle tar.gz is
extracted as data (never executed). Apply swaps the macOS
`.app` bundle in place on the next windowed launch, keeping
the previous build as a sibling backup; the following
launch's self-check (version match + render smoke, attempts
persisted before each try, cap 3) commits or locally rolls
back — rollback never fetches. Signed key rotation persists
in the profile update state and lets a successor key sign
the next manifest. Corrupt state refuses and surfaces; no
error is swallowed (secondary failures log at warn with the
primary error returned, mirroring the downloads precedent).

Key custody: settled by the owner 2026-12-28 (STATE.md) —
CI-held in a protected environment, release job only. The
mechanism is complete (`SPIRAL_UPDATE_PINNED_KEYS` baked in
at build time); no keypair exists yet, so current builds pin
no keys and refuse every check, as the dev-build CLI smoke
below shows. Provisioning the keypair and signer is owned by
`tasks/M3-121-update-release-signing.md` (owner-gated).
Windows/Linux apply paths are owned by
`tasks/M3-120-windows-linux-update-apply.md`; folding the
direct `ed25519-dalek` use and whole-buffer hashing into the
`spiral-crypto` facade (outside this task's owns:) is owned
by `tasks/M3-122-crypto-facade-ed25519.md`.

Deviations from owns:, all recorded per AGENTS.md §4:
`gates/M3.md` auto-update row and the
`docs/product-feature-map.md` §2 auto-update row corrected
(the audit-doc-drift lines this completion makes untrue —
the audit failed on exactly those two lines before the
correction); `docs/decisions/README.md` index entry (inside
owns: `docs/decisions/`); `CHANGELOG.md` Unreleased entry
(always allowed); the three follow-up task files above
(required by the leftover rule).

Commands run, with outcomes:

- `bash scripts/doctor.sh` — healthy (before any work).
- `cargo test -p spiral-browser --lib update` — 23 passed
  (colocated manifest/staging/preflight suites; two fix
  rounds on the way: tar fixture checksums, one WHATWG URL
  expectation corrected).
- `cargo test -p spiral-browser --test auto_update` — 7
  passed (staged happy path, digest/signature/expiry/
  unknown-signer refusals, equal-version up-to-date and
  downgrade refusal, signed rotation to a successor-signed
  manifest, confined-client loopback refusal, unconfigured
  refusal).
- `./target/debug/spiral-browser --update-status` then
  `--update-configure https://updates.example.org/manifest.json`
  then `--update-status` — source persisted and shown.
- `./target/debug/spiral-browser --update-check` (dev build,
  no baked-in keys) — refused `NoPinnedKeys`, exit 1, outcome
  recorded in state and shown by `--update-status`.
- `cargo clippy --locked -p spiral-browser --all-targets -- -D warnings`
  — clean after three lint fixes in the new module
  (`is_multiple_of`, `as_chunks`, redundant closure).
- `cargo fmt -p spiral-browser` — applied; changed files
  stayed inside the scope above.
- `bash scripts/audit-orphan-exports.sh` — OK, 0 orphans
  (every new public item has a consumer in `main.rs`, the
  integration suite, or colocated tests).
- `bash scripts/audit-doc-drift.sh` — clean after the status
  flip and the two audit-named row corrections (the first run
  failed only on the not-yet-done status).
- `just check` — ALL GREEN (twice: before and after the
  `ed25519-dalek` 2→3 bump described next; final tree green,
  including the workspace test suite and both audits).
- `just deny` — advisories, bans, licences, sources all ok.
  The first run failed on RUSTSEC-2026-0620 (curve25519-dalek
  4.x, pulled in by `ed25519-dalek` 2); fixed by moving to
  `ed25519-dalek` 3 (curve25519-dalek 5.1.1, the patched
  line) with no new deny ignore. Licence warnings for
  allowances no crate currently matches are pre-existing
  config warnings, not failures.
