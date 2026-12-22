# ADR 0012 — Single-owner URL: `Url` and `URLSearchParams` in `spiral-core`, IDNA via pinned `idna` + `idna_adapter`

- **Date:** 2026-12-18
- **Status:** Accepted
- **Task:** M2-02 (this PR implements it)

## Context

URL parsing existed three times, each time as a minimal
substring splitter with different tolerances:

| Site | Parser | Behaviour gaps |
|---|---|---|
| `crates/spiral-network/src/lib.rs` | `parse_http_url` | No IPv6, no IDNA, fragments kept in the request target, scheme checks by prefix |
| `crates/spiral-context/src/origin.rs` | `Origin::parse` | No userinfo, no IPv6, no IDNA, default ports kept as explicit |
| `crates/spiral-filter/src/runtime/match_url.rs` | `extract_host` | http/https only by prefix, no IPv6, no IDNA |

The three disagreed on edge cases (userinfo, ports, case), so
the same URL string could dial one host, originate from
another, and be filtered against a third. The June ownership
question (ADR 0007 parked IDNA's home `depends on URL parser
ownership`) was still open, and the M2 reissue assigned it:
one `Url` type, `spiral-core` as owner, WHATWG URL §4 parsing,
`URLSearchParams`, and IDNA/UTS #46 via `idna` 1.1 +
`idna_adapter` 1.2.x pinned precisely.

## Decision

1. **`spiral-core` owns the only `Url` type** (`crates/spiral-core/src/url.rs`,
   re-exported as `spiral_core::Url`, with `Host` and
   `UrlParseError`). This follows the ADR 0005/0010 precedent:
   shared boundary types live in the contract crate so every
   consumer depends *down* on it; no new upward edge is
   introduced. `spiral-network`'s dialling path and
   `spiral-context`'s `Origin::parse` now delegate to it.
2. **WHATWG URL Standard parsing, structured subset.** The
   parser implements input preprocessing (tab/newline removal,
   C0/space trimming), scheme scanning, special-scheme
   authority handling (backslash-as-slash, ignore-slashes),
   generic `//authority` URLs, opaque paths (cannot-be-a-base),
   `file:` URLs including Windows drive-letter normalisation,
   relative resolution against a base (scheme-relative,
   absolute-path, query/fragment-only, empty, merged-path),
   the §1.3 percent-encode sets, and §4.5 serialisation. It is
   a structured equivalent of the spec state machine for these
   cases, not a transliteration of every state.
3. **Hosts per §3.5.** Bracketed IPv6 (spec parser, serializer
   using the spec's compressed-piece-index algorithm — the
   first longest run of zero pieces is compressed),
   spec IPv4 parsing gated by the ends-in-a-number checker
   (radices 8/10/16, 1–4 parts), opaque hosts for non-special
   schemes (C0-set encoding), and domains via the domain
   parser with `beStrict = false` (ASCII pass-through
   lowercased, non-ASCII through UTS #46).
4. **IDNA via precisely pinned crates.** Workspace entries
   `idna = "=1.1.0"` and `idna_adapter = "=1.2.2"` (exact pins,
   both with compiled Unicode data). `idna` provides the
   UTS #46 `ToASCII` operation (`domain_to_ascii_cow` with
   `AsciiDenyList::URL`, hyphens allowed, DNS-length ignored —
   the WHATWG `beStrict = false` mapping); `idna_adapter`
   supplies the ICU4X backend `idna` links, and pinning it in
   the workspace table is what selects that backend's version
   in the lockfile. Exact pins keep the Unicode version behind
   domain processing from drifting on a lockfile refresh.
5. **`URLSearchParams` in `spiral-core`** (`url_search_params.rs`):
   the §5 urlencoded parser/serializer and the §6.2 IDL surface
   (   `append`, `delete`/`delete_pair`, `get`, `get_all`, `has`/
   `has_value`, `set`, stable `sort` (by UTF-16 code units,
   §6.2), iteration, `Display`).
   `Url::search_params()` bridges the two types.

## Consequences

- `spiral-network` and `spiral-context` lose their private
  parsers. Behaviour changes are the spec-correct ones:
  fragments no longer reach the wire, IPv6 and IDNA hosts
  dial correctly (resolver gets punycode / unbracketed IPv6,
  the `Host` header brackets IPv6), and `Origin` equality is
  now default-port-insensitive (`http://h:80` equals
  `http://h`). `Origin` still returns `Option` and cannot
  represent opaque origins (§4.7: `file:` including
  `file://host/…`, `about:`, `mailto:`, and every non-tuple
  scheme such as `foo://h/…`), which return `None`.
- **Recorded leftover, with residual risk:** `spiral-filter`'s
  `extract_host` is the third copy and still exists. It is
  outside this task's `owns:`; migrating it onto
  `spiral_core::Url` (keeping the `FilterHook` string
  interface) is the follow-up for the next task that owns
  `crates/spiral-filter/`. The network path mitigates the
  divergence at its own boundary: `Client::get`/`post` parse
  with `Url` first and consult the filter on a string derived
  from the parsed URL's canonical serialisation (with
  post-authority `@`s percent-encoded, so the filter's
  last-`@` host splitter cannot read a path segment as the
  host), never on the raw input, so for fetches
  through `Client` the filtered host and the dialled host
  are the same host (a known tracker spelled with a
  backslash, a percent-encoded dot, or an embedded tab is
  still blocked before dialling). The residual risk is any
  other caller that hands a raw string to
  `FilterHook::should_block`: until `extract_host` itself
  migrates, the filter in isolation can still read a
  different host from such a string than `Url` would
  canonicalise to.
- The IPC `url: String` fields in `spiral-core` are unchanged
  (typed `Url` over IPC is a separate, wider change);
  `Url::parse` is the validation point at each boundary.
- The optional Type-Verified URL layer from the task text is
  **not** taken in this PR: it is deferred until a consumer
  (capability grants, M2-18) needs proof-carrying URLs, rather
  than built speculatively on a parser that has just landed.
- No WPT `url/` harness exists yet, so compliance is claimed
  only to the colocated tests (81 lib tests in `spiral-core`,
  including spec-example cases: dot-segment resolution,
  ends-in-a-number IPv4, IPv6 compression, IDNA examples from
  §3.3/§3.5). A WPT url harness is the natural M2 follow-up.

## Wiring

Implemented by task M2-02 in this PR. Verification:
`cargo test -p spiral-core`, `cargo test -p spiral-network`,
`cargo deny check`, and `just check`.

## Addendum (M3-07, 2026-12-22)

The recorded leftover above is closed: `spiral-filter`'s
`extract_host` now parses with `spiral_core::Url` and returns
the canonical dialled host (M3-07, ADR 0043), so no second
host splitter remains. The IPC `url: String` fields and the
deferred Type-Verified URL layer are unchanged.
