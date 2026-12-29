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
  - "SPIRAL_UPDATE_PINNED_KEYS=test-a=197f6b23e16c8532c6abc838facd5ea789be0c76b2920334039bfa8b3d368d61 cargo test -p spiral-browser --test auto_update binary_"
  - "bash scripts/audit-doc-drift.sh"
  - "just check"
---

# M3-31 — Auto-update (signed manifests, staged install, rollback)

Gate M3 (`gates/M3.md`) lists auto-update as an exit criterion
("sandboxed, auto-updated") and requires it ticketed or waived
before M3 closes; `docs/product-feature-map.md` §9 records the
direction. Exit: the browser — through its user-driven
`--update-configure` / `--update-status` / `--update-check` /
`--update-preflight` CLI modes (the settings surface) and the
`--window` startup preflight — can check a user-configured,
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

- **Call path:** `--update-configure` / `--update-status` /
  `--update-check` / `--update-preflight` CLI modes and the
  `--window` startup preflight → update checker in the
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

`spiral-browser` binary (`--window` shell, its startup
preflight, and the `--update-configure` / `--update-status` /
`--update-check` / `--update-preflight` modes in `main.rs`) → update checker in the browser process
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

Fix round (PR #214 review, `.agent/fix.md` issues 1–5):

1. Persisted rotations now store the full signed manifest as
   evidence; `effective_pinned_keys` re-verifies each entry,
   chained in stored order from the compiled-in keys, on every
   load. Evidence-free or self-signed forged entries refuse
   with `StateCorrupt` (regression tests: colocated
   `forged_rotation_without_signed_evidence_refuses` and
   integration `forged_persisted_rotation_is_refused`).
2. The startup preflight no longer trusts state-supplied
   paths. Pending current/backup paths must equal the running
   bundle and its derived backup sibling; staged bundle and
   artefact paths must equal the derived staging locations
   (`staging/staged-<version>/…`, symlinks refused). Before
   any swap the stored signed manifest is re-verified against
   the effective pinned set at launch time, the kept artefact
   archive (`staged-<version>.artefact.tar.gz`, written at
   staging time) is re-hashed to the signed digest, and the
   bundle swapped in is freshly extracted from that archive.
   Refusals clear the offending entry and touch no path it
   named (regressions: forged staged path, forged pending
   backup path, tampered artefact — colocated plus binary).
3. `swap_bundles` cleans up its prepared tree on every failure
   path: a partial cross-filesystem copy is removed, and a
   same-filesystem renamed tree is renamed back to the staged
   path (failure-injection test
   `swap_failure_after_preparing_restores_the_staged_bundle`,
   whose retry then succeeds).
4. Acceptance now drives the binary: a new
   `SPIRAL_UPDATE_PINNED_KEYS=test-a=… cargo test … binary_`
   accept entry runs the `binary_*` tests, which execute the
   real `spiral-browser` binary through `--update-configure`,
   `--update-status`, `--update-check` and the new
   `--update-preflight` mode (same preflight `--window` runs,
   without opening a window) from inside a fake bundle —
   proving signed apply then local rollback through the
   binary when `test-a` is pinned at compile time, and
   fail-closed refusal with no pinned keys otherwise. The
   Exit/call-path wording now names these CLI modes as the
   settings surface instead of claiming a windowed settings
   page.
5. A failed outcome-record save no longer replaces the
   primary check result: it logs at warn and the primary
   result is returned (regression:
   `primary_refusal_is_returned_when_recording_it_fails`,
   read-only state directory, `BadSignature` preserved). The
   immediate rotation persist likewise logs and continues.

State-file format note: staged entries and rotations written
by the pre-fix build lack the new required fields and refuse
to load (`StateCorrupt`) rather than being trusted; no
production build ever shipped that format (no keys were
pinned), and affected users simply re-check.

Commands run in this fix round, with outcomes:

- `bash scripts/doctor.sh` — healthy.
- `cargo test -p spiral-browser --lib update` — 28 passed
  (23 before, +5: swap failure injection, three forged-state
  preflight refusals, forged rotation).
- `cargo test -p spiral-browser --test auto_update` — 12
  passed (7 before, +5: forged rotation, primary-error
  preservation, three `binary_*` tests in their fail-closed
  branch).
- `SPIRAL_UPDATE_PINNED_KEYS=test-a=197f6b23e16c8532c6abc838facd5ea789be0c76b2920334039bfa8b3d368d61 cargo test -p spiral-browser --test auto_update binary_` — 3 passed, with the test asserting the pinned key really is compiled in, so the signed apply/rollback branch through the binary ran.
- `cargo clippy --locked -p spiral-browser --all-targets -- -D warnings` — clean.
- `cargo fmt -p spiral-browser` — applied.
- `bash scripts/audit-orphan-exports.sh` — OK, 0 orphans.
- `bash scripts/audit-doc-drift.sh` — OK, 0 findings across
  19 checks.
- `just check` — ALL GREEN.
- `just deny` — advisories, bans, licences, sources all ok
  (pre-existing config warnings only).

Fix round 2 (orchestrator-made, PR #214 re-review): the
preflight's staged apply now refuses any authorised version
not newer than the installed build (`NotNewer`), closing
the forged-state replay of an older still-unexpired signed
release. Regression:
`preflight_refuses_a_staged_version_not_newer_than_installed`
(equal and newer installed versions both refuse, bundle
untouched, entry cleared). The runner's fix path refused
this round because round 1 widened `accept:` relative to
main; the change was made directly in the task worktree
and verified the same way (lib + integration suites,
`just check`).
