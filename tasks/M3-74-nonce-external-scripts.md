---
id: M3-74
title: Nonce-authorised external scripts
status: todo
branch:
agent:
depends_on:
  - M3-45
owns:
  - crates/spiral-network/src/policy.rs
  - crates/spiral-network/src/lib.rs
  - crates/spiral-browser/src/bin/spiral-renderer.rs
  - crates/spiral-browser/tests/nonce_scripts.rs
  - docs/product-feature-map.md
  - tasks/M3-74-nonce-external-scripts.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test nonce_scripts"
  - "just check"
---

# M3-74 — Nonce-authorised external scripts

M3-45 lifted the same-origin gate for external classic
scripts, but `spiral-network`'s CSP verdicts take no nonce
parameter, so a policy authorising a script by
`'nonce-…'` under `script-src`/`script-src-elem` still
fails closed on external scripts. Hash-based verdicts
already exist for inline script (`csp_allows_inline`);
the nonce path is the missing half.

## Goal

1. An external `<script>` whose `nonce` attribute matches
   the document policy's script nonce set is authorised
   under `SecurityContext` exactly as a host/source match
   would be, per hop (redirects re-judged with the same
   nonce).
2. Nonce comparison is constant-time (the `spiral-crypto`
   helper the policy module already uses for hashes), and
   a missing or mismatched nonce changes nothing: the
   fetch is refused before dialling, as today.
3. Module scripts follow the same rule (`script-src-elem`
   covers both classic and module elements).

## Integration sketch

`spiral-renderer.rs` script collection reads the element's
`nonce` attribute and carries it on the fetch context →
every hop is judged in `crates/spiral-network/src/lib.rs`
(`prepare_inner` → `check_csp`, which today calls
`document_headers.csp_allows(...)` with no nonce) →
`crates/spiral-network/src/policy.rs` gains the
nonce-aware script verdict the per-hop check consults →
dial via the broker unchanged. Boundary crossed:
renderer → brokered network client (the nonce rides the
existing fetch context; no new IPC). The nonce is
document data judged by the document's own policy, and
the network client still judges every hop before
dialling. A page cannot widen its own policy: the nonce
set comes from the response headers the browser recorded
for the document.

## Reachability

`main.rs --window` → page with nonce-authorised external
script → script executes; wrong nonce → refused pre-dial.
`nonce_scripts.rs` covers: matching nonce runs (classic
and module), mismatched/absent nonce refused, redirect
hop re-judged, and `'self'`-only policies unaffected.

## Result

_Not started._
