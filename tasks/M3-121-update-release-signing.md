---
id: M3-121
title: Release signing pipeline — provision the CI-held update key and signer
status: todo
branch:
agent:
depends_on:
  - M3-31
owns:
  - .github/workflows/
  - scripts/
  - tasks/M3-121-update-release-signing.md
accept:
  - "python3 scripts/sign-update-manifest.py --self-test"
  - "cargo test -p spiral-browser --test auto_update"
  - "just check"
---

# M3-121 — Release signing pipeline (owner-gated)

**Owner-gated:** this task provisions the update signing key
whose custody the owner settled on 2026-12-28 (CI-held,
protected environment, release job only; ADR 0051). It needs
the owner's go-ahead to create the protected environment and
secret, and the implementation follows the same rules as
every other workflow: GitHub-hosted runners only, SHA-pinned
actions, `contents: read` unless the accept below says
otherwise.

M3-31 shipped the complete verification side: builds bake in
pinned keys from `SPIRAL_UPDATE_PINNED_KEYS` at compile time
and refuse all updates while the set is empty. This task
supplies the producing side:

1. Generate the Ed25519 keypair inside the protected
   environment (private half as a secret only the release
   job can read; never printed, never committed, never on a
   developer machine).
2. A release workflow that builds the macOS bundle, packs
   the link-free `.tar.gz` artefact of ADR 0051, signs the
   manifest with the canonical payload (field order and hex
   rules spelled out in ADR 0051), and publishes both.
3. The same job builds release binaries with
   `SPIRAL_UPDATE_PINNED_KEYS` set from the public half, so
   shipped builds trust the release signer.
4. `scripts/sign-update-manifest.py --self-test` proves the
   signer's payload byte-for-byte against the browser's
   verifier (shared test vectors), so signer and checker
   cannot drift apart silently — the integration test's
   mirror already pins the format from the checker side.

Key rotation after provisioning uses the signed `rotate_to`
statement ADR 0051 defines; retiring the first key ships in
a later binary.

## Reachability

Release job (this task) → signed manifest + artefact →
`spiral-browser --update-check` → staged bundle →
`--window` startup preflight apply/self-check/rollback
(M3-31). Before this lands, production builds refuse all
updates by design.

## Result

_Not started._
