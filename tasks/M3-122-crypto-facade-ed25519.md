---
id: M3-122
title: Fold update verification into the spiral-crypto facade
status: claimed
branch: task/M3-122
agent: opencode/openrouter/~deepseek/deepseek-flash-latest
depends_on:
  - M3-31
owns:
  - crates/spiral-crypto/
  - crates/spiral-browser/src/update/
  - crates/spiral-browser/Cargo.toml
  - crates/spiral-crypto/Cargo.toml
  - tasks/M3-122-crypto-facade-ed25519.md
accept:
  - "cargo test -p spiral-crypto"
  - "cargo test -p spiral-browser --test auto_update"
  - "just check"
---

# M3-122 — spiral-crypto Ed25519 + streaming SHA-256 facade

`spiral-crypto` is Spiral's single namespaced entry point for
cryptographic primitives (its own docs name Ed25519 and
streaming helpers as the planned v0.1+ surface), but M3-31's
owns: did not include it, so the update module depends on
`ed25519-dalek` directly and buffers each artefact (capped
at 256 MiB) to hash it with the whole-buffer `sha256_hex`.
This task folds both into the facade:

1. `spiral-crypto` gains Ed25519 verify (and the key
   decoding) over `ed25519-dalek`, following the crate's
   existing Result-returning, no-swallowed-error style.
2. `spiral-crypto` gains an incremental SHA-256 hasher so
   the update checker can stream-verify the artefact digest
   instead of buffering it whole.
3. The update module switches to the facade and drops its
   direct `ed25519-dalek` dependency; behaviour (refusal
   points, error variants at the update boundary) is
   unchanged, proven by the existing auto-update suites.

No protocol change: manifest payload, signature encoding and
pinned-key format are exactly as ADR 0051 specifies.

## Reachability

`spiral-browser` update checker (M3-31) → `spiral-crypto`
facade, reached from `--update-check` and the `--window`
startup preflight as today.

## Result

_Not started._
