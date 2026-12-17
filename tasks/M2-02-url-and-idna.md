---
id: M2-02
title: URL parser, URLSearchParams and IDNA with single ownership
status: done
branch: task/M2-02
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on:
  - M1-03
owns:
  - docs/decisions/
  - crates/spiral-core/
  - Cargo.toml
  - Cargo.lock
  - deny.toml
  - crates/spiral-network/
  - crates/spiral-context/
accept:
  - "cargo test -p spiral-core"
  - "cargo test -p spiral-network"
  - "cargo deny check"
  - "just check"
---

# M2-02 — URL parser, URLSearchParams and IDNA with single ownership

One Url type owned by spiral-core (replacing the triplicated extract_host/Origin::parse minimal parsers), WHATWG URL section 4 parsing, URLSearchParams IDL, and IDNA/UTS#46 via idna 1.1 + idna_adapter 1.2.x pinned precisely. Ownership decision recorded as an ADR in docs/decisions/ in the same PR. Type-Verified URL layer is optional scope only if the core parser lands clean.

## Result

Single-owner URL landed in `spiral-core` (ADR 0012,
`docs/decisions/0012-url-single-ownership.md`):

- `crates/spiral-core/src/url.rs`: `Url` + `Host` +
  `UrlParseError`. WHATWG URL §4 parsing (preprocessing,
  special schemes with ignore-slashes and backslash handling,
  generic `//authority`, opaque/cannot-be-a-base paths,
  `file:` with Windows drive-letter normalisation, relative
  resolution against a base), §1.3 percent-encode sets, §4.5
  serialisation, §3.5 host parsing (UTS #46 domains, spec
  IPv4 behind ends-in-a-number, spec IPv6 with the §3.6
  serializer, opaque hosts), `serialised_origin()`.
- `crates/spiral-core/src/url_search_params.rs`:
  `UrlSearchParams` (§5 urlencoded parse/serialise, §6.2 IDL:
  append/delete/get/get_all/has/set/sort/iteration).
- IDNA via workspace pins `idna = "=1.1.0"` and
  `idna_adapter = "=1.2.2"` (root `Cargo.toml`, inherited by
  `spiral-core`); `Cargo.lock` regenerated (+25 packages,
  ICU4X 2.4 backend). `deny.toml` unchanged — `cargo deny
  check` passes as-is.
- Consumers rewired: `spiral-network`'s `parse_http_url` now
  delegates to `Url::parse` (fragments dropped from the
  request target, punycode/unbracketed-IPv6 resolver hosts,
  bracketed IPv6 `Host` header); `spiral-context`'s
  `Origin::parse` delegates to `Url` (default-port-insensitive
  equality, punycode hosts, IPv6 round-trip).
- `docs/decisions/README.md` updated (0012 in use, next free
  is 0013).

Commands run and outcomes:

- `bash scripts/doctor.sh` — healthy.
- `cargo test -p spiral-core` — PASS: 75 lib tests + 3
  integration tests, 0 failed (40 new `Url` tests, 14 new
  `UrlSearchParams` tests, colocated).
- `cargo test -p spiral-network` — PASS: all suites ok,
  0 failed (13 http_client integration tests included).
- `cargo test -p spiral-context` — PASS (run together with
  spiral-network during wiring).
- `cargo deny check` — PASS: advisories ok, bans ok,
  licenses ok, sources ok (no `deny.toml` change needed).
- `just check` — ALL GREEN: fmt, clippy `-D warnings` (after
  fixing two `manual_pattern_char_comparison` lints in
  `url.rs`), workspace tests, build, orphan-exports audit
  (spiral-core 25 symbols, all wired), tool-coverage,
  doc-drift 0 findings.

Left open:

- `spiral-filter`'s `extract_host` (the third minimal parser)
  still exists — outside this task's `owns:`; migration onto
  `spiral_core::Url` is recorded as the follow-up in ADR 0012
  for the next task owning `crates/spiral-filter/`.
- Type-Verified URL layer: not taken (optional scope);
  deferred per ADR 0012 until a capability consumer needs it.
- No WPT `url/` harness yet; compliance is claimed only to
  the colocated tests, including spec-example cases from
  §3.3/§3.5 and the §4.4 relative/dot-segment rules.
- IPC `url: String` fields unchanged (typed `Url` over IPC
  is a separate change); `Url::parse` is the boundary
  validation point.

## Fix round 1 — PR #35 review (2026-12-18)

All five blocking items from the live review of
`6aef15b` fixed, plus the three in-owns suggestions:

1. **Filter/dial divergence (security).**
   `Client::get`/`post` (`crates/spiral-network/src/lib.rs`)
   now parse first via `parse_http_url`, then consult the
   filter hook on a string derived from the parsed URL's
   canonical serialisation (`filter_consultation_url`:
   post-authority `@`s percent-encoded, so the filter's
   last-`@` splitter cannot read a path segment such as
   `/@example.com/` as the host), and only then resolve and
   dial — filter host and dialled host are the same.
   Regression tests: `filter_blocks_canonicalised_host_spellings`
   (default worst-offenders filter blocks
   `http://doubleclick.net\@example.com/`,
   `http://doubleclick%2Enet/`, and
   `http://doubleclick.net<TAB>/`, GET and POST),
   `parse_http_url_canonical_names_the_dialled_host` (also
   decimal-IP `2130706433` → `127.0.0.1`), and
   `filter_consultation_url_encodes_only_post_authority_at_signs`.
   ADR 0012's "cannot diverge" claim corrected to state the
   residual risk (raw-string `should_block` callers and the
   `extract_host` migration outside this task's `owns:`).
2. **`parse_with_base` same-scheme special and file base.**
   Scheme-state rule 6 implemented
   (`parse_special_relative_or_authority`): `https:foo` /
   `https:/foo` against an https base resolve relatively,
   two leading delimiters (`/` or `\`, any mix) open the
   authority, empty/`?`/`#` keep the base path. The file
   state is implemented against a `file:` base (`file:?q`,
   `file:#f`, `file:` keep the base path/query; single-slash
   keeps the base host and prepends a base drive letter;
   drive-letter input keeps the base host), and no-scheme
   references against a file base delegate to the file state.
   Tests: `same_scheme_special_resolves_against_base`,
   `file_state_against_file_base`,
   `file_state_keeps_base_host_and_drive_letter` (expected
   outputs verified against Node's WHATWG `URL` and the
   spec text; Node/Ada deviates from the spec only on the
   opaque-path space rule in item 3, where the spec text
   was followed).
3. **Opaque path encoding.** `parse_opaque_path_url` now
   uses the opaque path state: C0 control set plus
   space→`%20` only when immediately before `?`/`#`
   (`data:,a b` and `data:,a"b`/`<`/`>`/backtick stay
   literal; `data:,a ?x=1` → `data:,a%20?x=1`). The
   previous `data:,a b?x=1` expectation is corrected to the
   literal-space result. Test:
   `opaque_path_encoding_uses_c0_set`.
4. **IPv6 serializer.** `serialise_ipv6` now runs the spec
   compressed-piece-index algorithm to completion (first
   longest zero run wins): `[1:0:0:2:0:0:0:3]` →
   `[1:0:0:2::3]`, `[0:0:1:0:0:0:1:0]` → `[0:0:1::1:0]`
   (test extended in `ipv6_parsing_and_serialisation`).
5. **`serialised_origin`.** Tuple origins only for
   `ftp`/`http`/`https`/`ws`/`wss` (§4.7); `foo://h/x` and
   `file://host/x` now serialise as `null` (test updated
   and extended).

Suggestions folded in: `file://localhost/x` serialises
with an empty host (`file:///x`, test
`file_localhost_host_is_empty`); `Origin::parse` returns
`None` for `file:` and other opaque-origin schemes
including `foo://h/x` (tests in `spiral-context`);
`UrlSearchParams::sort` orders names by UTF-16 code units
(§6.2, test `sort_orders_names_by_utf16_code_units`).
ADR 0012 corrected (IPv6 claim, sort ordering, origin
statement, test count 75 → 81).

Commands run in this fix round (each as its own call):

- `bash scripts/doctor.sh` — healthy.
- `cargo test -p spiral-core` — PASS: 81 lib tests
  (6 new: `opaque_path_encoding_uses_c0_set`,
  `same_scheme_special_resolves_against_base`,
  `file_state_against_file_base`,
  `file_state_keeps_base_host_and_drive_letter`,
  `file_localhost_host_is_empty`,
  `sort_orders_names_by_utf16_code_units`) + 3 integration
  tests, 0 failed.
- `cargo test -p spiral-network` — PASS: 15 lib tests
  (2 new), 10 filter-hook integration tests (1 new
  regression test), 13 http_client integration tests,
  0 failed. (A first run during development failed the new
  backslash-spelling regression test because canonical
  `/@example.com/` trips `extract_host`'s last-`@` search;
  `filter_consultation_url` was added for exactly that and
  the test then passes.)
- `cargo test -p spiral-context` — PASS: 27 lib tests
  (1 new) + 1 integration test + 1 doc-test, 0 failed.
- `cargo deny check` — PASS: advisories ok, bans ok,
  licenses ok, sources ok (warnings only, pre-existing).
- `cargo fmt --all` — applied (no semantic change).
- `just check` — ALL GREEN: fmt, clippy `-D warnings`,
  workspace tests, build, orphan-exports audit (0 orphans
  across 19 crates), tool-coverage, doc-drift 0 findings.

No paths outside this task's `owns:` were touched
(changed: `crates/spiral-core/`, `crates/spiral-network/`,
`crates/spiral-context/`, `docs/decisions/0012-…`, and this
task file). Scratch oracle files under `.agent/` were
deleted before hand-in.
