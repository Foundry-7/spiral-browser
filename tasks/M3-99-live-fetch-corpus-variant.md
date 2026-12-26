---
id: M3-99
title: Live-fetch corpus variant
status: todo
branch:
agent:
depends_on:
  - M3-46
owns:
  - tests/real-site-corpus/
  - tasks/M3-99-live-fetch-corpus-variant.md
  - CHANGELOG.md
accept:
  - "cargo run --release --manifest-path tests/real-site-corpus/Cargo.toml"
  - "just check"
---

# M3-99 — Live-fetch corpus variant

Filed verbatim from `docs/research/2026-12-measurement-depth-2.md`.

Opt-in live mode (`--live`) driving the same shell path
against the real URLs (M3-07 address racing landed;
gnu.org reachability re-probed at claim time); snapshot
mode stays the gated default. Live results are reported,
never baseline-gated (non-deterministic).

## Reachability

Opt-in live run reports per-site outcomes beside the
snapshot gate; the gated snapshot command remains the
accept path above.

## Result

_Not started._
