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
- **`crates/spiral-core/src/lib.rs`**: ~~`HttpResponse::header`
  case-insensitive lookup~~ — added in the original run, then
  removed in the fix round below (no consumer: the suite reads
  policy headers from the raw `(name, value)` hop list via
  `ResponseSecurityHeaders::collect`).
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

### Fix round (cross-vendor review, PR #60 head `4b540ce`)

Blocking items fixed, with colocated regression tests:

- **`csp_allows_eval` fallback chain** (`policy.rs`): now
  consults only `["script-src", "default-src"]` per CSP
  Level 3 §6.1.10, instead of the `script-src-elem` chain.
  New test `csp_eval_ignores_script_src_elem_and_attr` covers
  both orderings for elem and attr directives, plus the
  `default-src` fallback in each direction.
- **`HstsStore::should_upgrade` expired-entry shadowing**
  (`policy.rs`): an expired exact-host entry is now treated
  as absent and falls through to the ancestor
  `includeSubDomains` walk (RFC 6797; consult no longer
  depends on `prune_expired` being called). New test
  `hsts_expired_exact_entry_falls_through_to_ancestor`.

Non-blocking review suggestions also addressed:

- Bracketed IPv6 CSP host sources (`[::1]`, `[::1]:8443`) now
  match (host normalised in `parse_host_source`; serialisation
  re-brackets). New test `csp_ipv6_host_source_matches`.
- Hand-rolled base64 decode/encode replaced with the vetted
  `base64` crate (already a `spiral-network` dependency);
  the strict padded-shape guard is kept.
- Dead `HttpResponse::header` removed from `spiral-core`
  (see correction above).
- `connect_websocket` now consults the installed
  `SecurityContext` before dialling: mixed-content refusal,
  then the CSP `connect-src` verdict
  (`check_ws_security_context`). Integration test
  `websocket_dial_honours_mixed_content_and_csp_connect`
  covers both refusals and an unblocked control. The
  mixed-content doc claim this backs is corrected to name
  the actual guard.
- Nits: `is_ip_host` simplified to the single `IpAddr` parse;
  the duplicated unreachable `is_ip_host` check in
  `should_upgrade` removed; `is_simple_request` doc no longer
  mentions a nonexistent `mode` parameter.
- Documented, behaviour unchanged: the COEP call site now
  names the inherited suffix approximation of eTLD+1
  (registrable-domain reduction is the navigation layer's
  input per `StorageKey`'s contract and has not landed), and
  `SecurityContext::is_navigation` documents that navigations
  send no `Referer` because the context models the embedding
  document, not a navigation source.

Commands run (each as its own call):

- `bash scripts/doctor.sh` — healthy.
- `cargo fmt --all` — applied.
- `cargo test -p spiral-network --lib --locked -- csp_eval_ignores hsts_expired_exact csp_ipv6 base64_round_trip`
  — 4 passed.
- `cargo test -p spiral-network --locked --test security_policy --test websocket_client`
  — 8 + 3 passed.
- `cargo test --workspace` (accept 1) — all suites pass,
  0 failed (spiral-network lib now 92 tests; security_policy
  integration now 8).
- `just check` (accept 2) — **ALL GREEN** (fmt, clippy
  `-D warnings`, full workspace tests, build, orphan-exports
  0 orphans incl. `spiral-core` 25 symbols and
  `spiral-network` 68 symbols, tool-coverage, doc-drift).

The original PR also touched `Cargo.lock` (outside `owns:`):
a mechanical consequence of the new `spiral-crypto`
dependency edge, noted here per the review nit.

Left open (added by the fix round):

- Registrable-domain (eTLD+1) reduction for the COEP
  same-site test and `is_same_site` generally; until the
  navigation layer supplies reduced sites, `a.github.io` /
  `b.github.io` read as same-site.
- Navigation-source `Referer` (the source document's
  referrer policy applied to top-level navigations) once
  navigations are wired through `SecurityContext`.
- HSTS `ws:` → `wss:` upgrade on the WebSocket dial (the
  mixed-content and CSP guards are wired; HSTS rewriting
  currently covers `http` fetches only).
