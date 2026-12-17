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
