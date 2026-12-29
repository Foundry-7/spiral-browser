# ADR 0051 — Auto-update: signed manifests, staged install, rollback

- **Date:** 2026-12-29
- **Status:** Accepted (owner custody decision 2026-12-28; implemented on branch `task/M3-31` in PR #214, pending the owner's `owner:approved` label there; not yet merged)
- **Task:** M3-31
- **Builds on:** ADR 0017 (fail-closed egress classification),
  M3-21 (download placement and the confined agent client),
  M3-22 (navigation security policy), `docs/product-feature-map.md`
  §9 (shipping direction)

## Context

Gate M3 lists "sandboxed, auto-updated" as an exit criterion, and
auto-update is the one surface where the browser installs
executable code on the user's disk. The direction recorded in
the feature map is uncompromising: updates are off until the
user configures a source, an update check is egress and is
treated like it (visible source URL, no telemetry payload), and
nothing is staged — let alone executed — before its signature
verifies. Renderer processes and agents must never be able to
trigger or influence an update.

Key custody is an owner decision (AGENTS.md §6). The owner
decided on 2026-12-28 that the update signing key is CI-held:
a protected GitHub Environment secret used only by the release
job, never on a developer machine, never in this repository.
That settles *where the key lives*; no release pipeline exists
yet, so no production keypair has been generated. The
implementation must therefore be complete and fail closed with
an empty pinned set, and provisioning becomes a follow-up task
(M3-121), not something this task invents with a test key.

## Decision

1. **Manifest format.** A manifest is one JSON document,
   `{ "body": {…}, "signature": "<128 hex>" }`. The body is
   `version` (`major.minor.patch`), `artefact_url`,
   `artefact_sha256` (lowercase hex), `artefact_len`,
   `expires_at_unix`, `key_id`, and an optional `rotate_to`
   (`key_id`, `public_key_hex`). The signature is Ed25519
   (RFC 8032) over the body's compact JSON serialisation with
   keys in exactly that order (`rotate_to` omitted when
   absent; rotation keys in the order given). That encoding is
   the contract the external release signer implements;
   verification reserialises the parsed body in the same order
   and checks structure strictly (unknown fields refused), so
   a signer that emits a different encoding produces manifests
   that refuse, never ones that silently pass.
2. **Pinned keys, baked in at build time.** Release builds
   bake the pinned set from the `SPIRAL_UPDATE_PINNED_KEYS`
   environment variable (comma-separated `key_id=hex`) read at
   compile time; the release job sets it from the CI-held
   public half. Ordinary builds pin nothing, and every check
   then refuses with "no pinned release keys" — fail closed,
   never unsigned, never a test key. The browser only ever
   verifies; the private key exists only in the release job
   (M3-121 owns provisioning and the signer).
3. **Fail-closed verification, in order.** Parse strictly →
   empty pinned set refuses → the named `key_id` must be
   pinned (unknown signer refuses outright, the ADR 0017
   posture) → the Ed25519 signature over the canonical body
   must verify (vetted `ed25519-dalek` crate; no hand-rolled
   cryptography) → the manifest must be unexpired → digest,
   length and artefact URL must be structurally sound. Only
   then does version policy apply in the checker: equal to the
   installed build is "up to date", older refuses as a
   downgrade (a replayed old signed manifest does nothing).
   Every outcome, refusal included, is recorded in the state
   file and shown in the settings view (`--update-status`);
   a corrupt state file surfaces as an error and refuses
   rather than resetting trust anchors.
4. **Rotation is a signed statement.** A manifest may carry
   `rotate_to`, signed by the current pinned key because the
   signature covers the whole body. A verified new key is
   persisted in the profile update directory together with
   the full signed manifest that carried it, and on every load
   that evidence is re-verified, chained from a compiled-in
   key, before the successor extends the pinned set — a
   `rotated_keys` entry with no such evidence (or evidence
   signed by the successor itself) refuses (the integration
   test proves a successor-signed manifest staging under a
   checker that still pins only the predecessor at
   construction, and a forged persisted rotation refusing). A rotation
   renaming a pinned id to different key bytes refuses the
   whole manifest. Compiled-in keys are never removed by a
   rotation; retiring a key ships in a new binary.
5. **Confined fetch, verified before staging.** Manifest and
   artefact are fetched through the egress-confined client
   (the M3-21 agent posture: loopback, private and link-local
   refused on the canonical URL and every resolved address,
   per hop, redirects included) — never the unconfined user
   client, and never with the browser's cookie stores (the
   update client installs none). Both fetches are size-capped
   while streaming (1 MiB manifest, 256 MiB artefact); the
   artefact's length and SHA-256 (via `spiral-crypto`) must
   match the signed manifest before extraction is attempted.
   Authenticity rests on the signature and digest, so plain
   http sources are acceptable to configure; confinement
   still governs where any fetch may go.
6. **Artefact format and extraction.** The artefact is a
   gzipped tar holding exactly one top-level bundle directory
   (on macOS, the `.app`). Release bundles are link-free by
   construction, and staging refuses symlink/hardlink entries,
   absolute or `..` paths, multiple top levels, and oversize
   archives (100k entries, 1 GiB extracted) before unpacking
   into a fresh staging directory under the profile update
   dir. Nothing downloaded is executed at any point; staging
   is extraction as data plus a state record.
7. **Apply on restart, local rollback.** On the next windowed
   launch the browser process swaps the staged bundle into
   the running bundle's place (sibling staging, then in-
   directory renames; the replaced build is kept as a sibling
   backup), and the *following* launch runs the first-launch
   self-check: the running build must report the applied
   version and must still render a document through the
   ordinary slice pipeline. Pass commits (backup deleted);
   failure — or three spent attempts, persisted before each
   check so a crash loop terminates — swaps the backup back.
   Rollback is local only and never fetches, so it cannot be
   used as a downgrade path. Outside a bundle (development
   and CLI builds) apply is skipped and the build stays
   staged. A rollback aborts that launch with instructions to
   relaunch; other preflight failures log loudly and launch
   continues on the installed build. The persisted state is
   never authoritative for the paths this touches: a pending
   entry's current and backup paths must equal the running
   bundle and its derived backup sibling, a staged entry's
   paths must equal the derived staging locations under the
   profile update directory, symlinks there refuse, and
   before any swap the stored signed manifest is re-verified
   against the pinned set at launch time, the kept artefact
   archive is re-hashed against the signed digest, and the
   bundle swapped in is freshly extracted from that archive —
   never the already-extracted tree. A failed swap restores
   or removes its prepared tree on every path, so it cannot
   strand a sibling that blocks the next attempt.
8. **Off until configured, browser-process only.** The source
   URL is user-configured (`--update-configure`, persisted in
   the profile update directory, shown verbatim by
   `--update-status`); with none configured, checks refuse
   without any network activity. The update directory is
   `--update-dir`, else `<profile>/updates`; with neither,
   updates stay inert instead of falling back to the working
   directory. No renderer or MCP/agent surface reaches this
   module.

## Consequences

- Production builds refuse every update until M3-121
  provisions the CI-held keypair and signer: the mechanism is
  complete, the trust anchor is an owner/CI operation. That
  is deliberate — shipping a generated-in-repo key would put
  the private half one commit away from disclosure.
- The artefact is held in memory (capped at 256 MiB) to hash
  it with `spiral-crypto`'s whole-buffer SHA-256 before it
  touches disk. A streaming hasher in the facade would remove
  the buffer; folding the Ed25519 verification (used directly,
  because `spiral-crypto` is outside this task's owns:) into
  the facade is the same follow-up, M3-122.
- macOS is the first apply path. Windows and Linux reuse the
  verified manifest, fetch and staging code with their own
  swap mechanics (M3-120).
- A compromised profile update directory can replace the
  configured source and delete or corrupt staged material
  (denial of updates) — but not the compiled-in pinned keys,
  and not trust: a persisted rotation is honoured only with
  signed evidence chaining from those keys, re-verified on
  every load, and the preflight derives and validates every
  install path and re-verifies the signed manifest and
  artefact digest before swapping, so forged state cannot
  point the swap at an arbitrary bundle or make the checker
  trust a new signer. That is the same trust domain as the
  persistent cookie store, narrowed to denial.

## Wiring

M3-31 (`crates/spiral-browser/src/update/`, `--update-status` /
`--update-configure` / `--update-check` / `--update-preflight`
modes and the `--window` startup preflight in `main.rs`);
behavioural proof in
`crates/spiral-browser/tests/auto_update.rs` (signed staging,
digest/signature/expiry/unknown-signer/downgrade refusals,
signed rotation, forged persisted rotation, confined-client
loopback refusal, unconfigured refusal, and the `binary_*`
tests driving the `spiral-browser` binary's update modes and
preflight) with colocated unit tests for verification,
extraction, swap/rollback, forged preflight state and the
preflight state machine.
