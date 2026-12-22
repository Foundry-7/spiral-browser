# ADR 0043 — Networking completion 2: PSL, HTTP/2, racing dials

- **Date:** 2026-12-22
- **Status:** Accepted (implemented on branch `task/M3-07` for owner review; not yet merged)
- **Task:** M3-07
- **Builds on:** ADR 0012 (single-owner URL parser), ADR 0039
  (renderer socket broker), M2-10/M2-11 (networking and the
  security-policy suite), M3-22 (per-document security
  context and persisted HSTS), M3-34 (brokered dialling)

## Context

The M2-10/M2-11 backlog left six networking gaps, each
recorded where it was approximated or deferred:

1. No HTTP/2: ALPN advertised `http/1.1` only (the M2-10 spike
   note), so every HTTPS fetch paid HTTP/1.1 semantics.
2. No public suffix list: same-site tests suffix-matched
   hosts (`a.github.io` / `b.github.io` counted same-site),
   cookie `Domain=` accepted public suffixes, and the
   top-level site for `StorageKey` partitioning was whatever
   the caller supplied, pre-reduced or not.
3. `spiral-filter`'s `extract_host` was a hand splitter that
   disagreed with the dialling parser on `@`-in-path,
   percent-encoded dots, integer IPs and excess slashes
   (the M2-02 follow-up).
4. The egress classifier called `0.0.0.0/8`, `192.0.0.0/24`,
   `198.18.0.0/15`, `240.0.0.0/4` and `fec0::/10` public.
5. Direct dials tried resolved addresses sequentially: one
   unreachable IPv6 address consumed the whole request
   timeout before IPv4 was tried (measured on the M3-06
   machine; every sequential external fetch timed out there
   despite working IPv4).
6. `ws:` never upgraded under HSTS, and CORS preflight
   existed only as a policy predicate with nothing driving
   it on the wire.

## Decision

1. **PSL via the vetted `psl` crate, policy in
   `spiral-network::psl`.** Mozilla's list is bundled compiled
   in the crate (publicsuffix.org list, ICANN + PRIVATE
   sections; no build-time download, unlike the
   `publicsuffix` crate whose build script fetches the list).
   Spiral owns the surface over it: host normalisation,
   IP/single-label/public-suffix fallbacks, `site_for_origin`.
   Consumers: `policy::is_same_site`, the cookie jar's
   same-site test and `Domain=` validation (a public-suffix
   `Domain=` is now refused), and the client's top site —
   caller-supplied values are PSL-reduced at
   `set_top_level_site`, and when none is supplied the site
   is derived per hop from the security context's document
   URL (M3-22 made that context real). `StorageKey`'s contract
   is unchanged: it still records the site it is given; the
   network layer now always gives it a reduced one.
2. **HTTP/2 by ALPN through hyper, no new dependency.**
   `spiral-net` advertises `h2` then `http/1.1`;
   `spiral-network` reads the negotiated protocol off the
   finished TLS stream and drives hyper's `http2` sender when
   the server selected `h2`. Both hyper senders yield
   `Response<Incoming>`, so the pool became a two-variant
   `Sender` enum and the exchange path above it is
   version-agnostic. HTTP/2 requests use absolute-form URIs
   (hyper's h2 layer requires scheme + authority). WebSocket
   dials advertise `http/1.1` only (`TlsConnector::http11_only`):
   the RFC 6455 upgrade must never negotiate HTTP/2.
   Cleartext h2c is not implemented (browsers do not use
   prior-knowledge h2c for navigations either).
3. **Address-family racing in the direct dial paths.** A
   small poll-based racer (`connector::race_tcp_connect`,
   simplified RFC 8305: 250 ms stagger, fast failure starts
   the next attempt) now backs `DirectConnector::dial_first`
   (the broker's dial path, ADR 0039), the client's direct
   route, and WebSocket dials. TLS/handshake run once on the
   winning stream.
4. **Reserved ranges classify `Reserved` and never dial.**
   `AddressClass::Reserved` covers `0.0.0.0/8`,
   `192.0.0.0/24`, `198.18.0.0/15`, `240.0.0.0/4` and
   `fec0::/10` (embedded-IPv4 IPv6 forms classify by their
   embedded address, as before). Unreachable under every
   policy, including permissive.
5. **Filter host extraction parses with `spiral_core::Url`.**
   The M2-02 follow-up lands: `extract_host` returns the
   canonical host the client dials (punycode, dotted IPv4,
   unbracketed IPv6), restricted to http/https as before.
   One behaviour change is deliberate: `https:///foo` now
   yields host `foo` (WHATWG collapses the slashes and the
   dial goes to `foo`) instead of `None`.
6. **`ws:` → `wss:` under HSTS; automatic CORS preflight.**
   `hsts_rewrite` upgrades both plain schemes, and
   `connect_websocket` rewrites before its security checks.
   The buffered and streaming request engines run an
   automatic preflight per hop when a non-navigation security
   context is installed, the hop is cross-origin, and the
   request is non-simple: an `OPTIONS` hop (no cookies)
   through the normal egress/filter/TLS machinery, judged by
   the existing `check_preflight`, with credentials modelled
   as "the jar would send a cookie". HSTS persistence itself
   already landed in M3-22 (per-profile `hsts.txt` beside the
   profile history, preloaded and merged by renderers); this
   task needed no change there.

## Consequences

- `psl` 2.1 + `psl-types` join the dependency graph
  (MIT/Apache-2.0, inside `deny.toml` allowances);
  `cargo deny` covers them like every other crate.
- `AddressClass` gains a variant; the one exhaustive match
  outside the owning crates (`spiral-browser`'s Local Network
  Access classifier) treats `Reserved` as unreachable, same
  as documentation ranges.
- Site-related behaviour changes are correctness fixes with
  visible edges: tenants of a private suffix are now
  cross-site to each other (cookies, COEP/CORP, storage
  partitioning all follow), and cookies scoped to a public
  suffix are refused at store time.
- No preflight cache (`Access-Control-Max-Age`): every
  non-simple cross-origin fetch preflights. Caching is a
  follow-up if measurement shows it matters.
