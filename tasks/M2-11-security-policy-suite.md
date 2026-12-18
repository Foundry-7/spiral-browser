---
id: M2-11
title: Security policy suite — SOP, CSP, HSTS, CORS family, mixed content
status: done
branch: task/M2-11
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on:
  - M2-10
owns:
  - crates/spiral-core/
  - crates/spiral-network/
  - crates/spiral-context/
  - crates/spiral-fmt/
accept:
  - "cargo test --workspace"
  - "just check"
---

# M2-11 — Security policy suite — SOP, CSP, HSTS, CORS family, mixed content

The suite with no June packet home: same-origin policy enforcement points, CSP parsing/enforcement (including hash/nonce interaction with Pillar-3 transforms), HSTS, Referrer-Policy, Permissions-Policy, COOP/COEP/CORP, CORS, mixed-content blocking. Each policy lands with WPT http-state/csp/security-policy subset evidence from M1-01 or a dedicated fixture test.

## Result

Security policy suite landed inside `owns:` only
(`crates/spiral-core/`, `crates/spiral-network/`,
`crates/spiral-context/`, `crates/spiral-fmt/`). The dispatched
Ember run implemented the suite and then died on an OpenRouter
credit-concurrency error before hand-in; the orchestrator
completed it in the same worktree (formatting, two clippy fixes,
two dead-helper removals, this Result, and the accept reruns
below).

What changed:

- **`crates/spiral-network/src/policy.rs`** (new): the suite
  proper — same-origin/same-site tests (incl. opaque-origin and
  schemeful same-site handling); mixed-content decisions;
  HSTS (`parse_hsts` per RFC 6797 §6.1, `HstsStore` with
  injectable clock, expiry, `max-age=0` deletion, sub-domain
  walk, and `hsts_rewrite`); Referrer-Policy (all eight tokens,
  `referrer_header` shaping); Permissions-Policy parsing and
  allowlist evaluation; COOP value parsing and
  COOP/COEP/CORP isolation + embed decisions; CORS safelists,
  simple-request detection, `check_preflight` verdicts and
  exposed-header filtering; CSP parsing with the standard
  directive fallback chain, URL/inline/eval/frame-ancestor/
  form-action/base-uri verdicts, hash (`sha256/384/512` via
  `spiral-crypto`, constant-time digest comparison) and nonce
  handling, and SRI matching. 36 colocated tests.
- **`crates/spiral-network/src/lib.rs`**: `SecurityContext`
  (document URL, collected response security headers,
  navigation flag, fetch kind) installed via
  `Client::set_security_context`, consulted per hop before
  dialling: HSTS rewrite/record, mixed-content refusal, CSP
  fetch refusal, COEP refusal, and Referrer header shaping on
  the wire. Navigations are never CSP/mixed-content blocked by
  their own not-yet-known policies. 7 integration tests in
  `tests/security_policy.rs` against loopback servers.
- **`crates/spiral-fmt/src/meta_policy.rs`** (new):
  `extract_meta_policies` pulls CSP/Referrer-Policy `<meta>`
  elements off a parsed DOM in document order, dropping (and
  reporting) directives forbidden in meta-delivered CSP
  (`frame-ancestors`, `report-uri`, `sandbox`, …). 5 tests.
- **`crates/spiral-context/src/origin.rs`**: `Origin::
  is_same_origin` / `is_secure` SOP spellings (+1 test).
- **`crates/spiral-core/src/lib.rs`**: `HttpResponse::header`
  case-insensitive lookup for policy-header consumers.
- **`crates/spiral-network/Cargo.toml`**: `spiral-crypto`
  dependency for CSP/SRI hashing (no hand-rolled digests).

Commands run (orchestrator completion, each as its own call):

- `cargo test --workspace --locked` (accept 1) — all suites
  pass, 0 failed.
- `cargo fmt --all` — applied (the dispatched run died before
  formatting).
- `just check` (accept 2) — first run failed clippy
  (`manual_is_multiple_of`, `manual_pattern_char_comparison`
  in `policy.rs`); both fixed in place. Second run failed the
  orphan audit (`hsts_applies`, `is_same_origin_with_base`
  were dead public helpers duplicating `HstsStore::
  should_upgrade` / `is_same_origin`); both removed. Re-run:
  **ALL GREEN** (fmt, clippy `-D warnings`, full workspace
  tests, build, orphan-exports 0 orphans incl.
  `spiral-network` 68 symbols, tool-coverage, doc-drift).

Decisions:

- Enforcement is opt-in via `SecurityContext`, mirroring the
  M2-10 egress policy: no context installed preserves the
  pre-M2-11 client behaviour (the slice and loopback tests are
  unaffected); the embedding layer installs the document's
  context when it wires navigations.
- CORS preflight and Permissions-Policy land as tested
  decision-surface APIs (`check_preflight`, `exposed_headers`,
  `PermissionsPolicy::is_allowed`): the wire client does not
  yet auto-send preflights or gate feature APIs, because the
  requester/feature context lives in the engine layer built by
  later tasks.
- Hash-source matching compares decoded digests in constant
  time (`constant_time_eq`); the base64 encoder used to build
  test hash expressions is `#[cfg(test)]`.
- No WPT http-state/csp/security-policy harness number is
  claimed: no such harness exists in the repo (M1-01 covers
  parser subsets only), so each policy carries the dedicated
  fixture/unit tests above instead of a percentage.

Left open:

- Wiring `SecurityContext` installation into the browser
  navigate path (document response headers → context), and
  Vortex-side CSP checks for inline script/eval once script
  execution consumes documents.
- Automatic CORS preflight sending from the client once the
  engine supplies requester/credentials context.
- HSTS persistence beside the cookie jar (the store here is
  in-memory with an injectable clock).
- A WPT security-policy harness for a measured percentage.
