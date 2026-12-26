//! Security policy suite (M2-11) — SOP, CSP, HSTS, CORS family,
//! Referrer-Policy, Permissions-Policy, COOP/COEP/CORP and
//! mixed-content blocking.
//!
//! The suite with no June packet home: the shared helpers every
//! other Spiral layer consults when a page, a response header, or
//! a subresource fetch crosses a trust boundary. Each policy
//! lands with dedicated fixture tests here (one per enforcement
//! point) and, where the wire carries it, loopback evidence in
//! the integration tests of this crate. Nothing in here dials
//! anything and nothing here is a claim measured by an external
//! harness: the "WPT http-state/csp/security-policy subset
//! evidence from M1-01" that the task names has no runner in the
//! repository today, so the fixture tests below are the evidence
//! this task ships, and the subset runners are recorded
//! follow-ups.
//!
//! Conventions used throughout:
//!
//! - Parsing never fails closed silently and never fails open:
//!   malformed policy values parse to the spec's
//!   unknown-value behaviour (documented at each parser), and
//!   structurally invalid input is reported with a typed error.
//! - Hash matching for CSP hashes and SRI uses `spiral-crypto`'s
//!   SHA-256 (vetted crates only; AGENTS.md §6) with base64 from
//!   the workspace table. Hash comparison is constant-time
//!   (see [`constant_time_eq`]).
//! - The document is the authority. Every check takes the
//!   embedding document's URL or origin explicitly — no ambient
//!   "current page" state — so the checks wire into the fetch
//!   path, the parser, and the JS layer alike.

use std::collections::HashMap;
use std::time::Duration;

use base64::Engine as _;
use spiral_core::Url;
use spiral_crypto::Crypto;

// ---------------------------------------------------------------------------
// Small shared helpers
// ---------------------------------------------------------------------------

/// Lowercase a header name for lookup in the response map shape.
fn normalise_header_name(name: &str) -> String {
    name.trim().to_ascii_lowercase()
}

/// Look a header up case-insensitively in a `(name, value)` list
/// (last value wins, matching the response-map collapse).
fn header_value<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .rev()
        .find(|(n, _)| n.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

/// Constant-time byte equality for token-shaped secrets (CSP/SRI
/// hash digests, nonces). Lengths are compared first — digest
/// lengths are public, not secret — and the tail comparison runs
/// without early exit.
#[must_use]
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff: u8 = 0;
    for i in 0..a.len() {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

/// Decode standard base64 (with padding) per RFC 4648 via the
/// vetted `base64` crate (already a `spiral-network`
/// dependency for WebSocket keys). Returns `None` on any
/// malformed input: the length/emptiness guard keeps the
/// strict padded-shape contract (whitespace, URL-safe
/// alphabet and missing padding are rejected rather than
/// guessed at), and the crate validates the alphabet and
/// padding placement.
fn base64_decode(text: &str) -> Option<Vec<u8>> {
    if text.is_empty() || !text.len().is_multiple_of(4) {
        return None;
    }
    base64::engine::general_purpose::STANDARD.decode(text).ok()
}

/// Encode bytes as standard base64 with padding (RFC 4648 §4)
/// via the vetted `base64` crate. Used by the test fixtures to
/// build hash expressions; the production hash path decodes
/// the policy's digest and compares bytes.
#[cfg(test)]
fn base64_encode(data: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(data)
}

/// The normalised host used by site/origin comparisons:
/// lowercased, IPv6 brackets stripped, trailing dot stripped.
fn normalise_host(host: &str) -> String {
    let host = host.trim();
    let host = host.strip_prefix('[').unwrap_or(host);
    let host = host.strip_suffix(']').unwrap_or(host);
    host.trim_end_matches('.').to_ascii_lowercase()
}

/// Whether a host is an IP literal (v4 or v6).
fn is_ip_host(host: &str) -> bool {
    host.parse::<std::net::IpAddr>().is_ok()
}

// ---------------------------------------------------------------------------
// Same-origin policy (SOP)
// ---------------------------------------------------------------------------

/// Whether two URLs share an origin (Fetch §4.3 same-origin
/// test): scheme, host, and port all equal, with the scheme
/// default port normalised — `http://example.com:80/` and
/// `http://example.com/` are the same origin because the parser
/// elides the default port on both sides.
///
/// `None`-origin rules: opaque origins (`'null'` serialisation —
/// `data:`, `about:`, `file:`, non-special schemes) never match
/// anything, not even themselves, because each opaque origin is
/// unique by definition. A `data:` document is therefore never
/// same-origin with its child frames.
#[must_use]
pub fn is_same_origin(a: &Url, b: &Url) -> bool {
    if a.serialised_origin() == "null" || b.serialised_origin() == "null" {
        return false;
    }
    a.scheme() == b.scheme() && a.host_str() == b.host_str() && a.port() == b.port()
}

/// Scheme class for same-site purposes: secure schemes
/// (`https`, `wss`) versus plain schemes (`http`, `ws`).
/// Cross-class pairs are never same-site (the Fetch/Cookies
/// cross-site definition counts scheme downgrade as cross-site).
fn secure_class(scheme: &str) -> bool {
    matches!(scheme, "https" | "wss")
}

/// Whether `a` and `b` are same-site in the Fetch sense:
/// scheme classes match (both secure or both plain) and the
/// hosts are equal or one is a subdomain of the other, unless
/// either host is an IP literal, in which case only exact
/// equality counts. Ports are ignored (site ignores ports).
///
/// Hosts are reduced to registrable domains (eTLD+1) under
/// the public suffix list (M3-07, [`crate::psl`]): two hosts
/// are same-site iff their registrable domains are equal, so
/// `a.github.io` / `b.github.io` are cross-site while
/// `news.example.com` / `blog.example.com` are same-site. This
/// is the same test the cookie jar applies; it lives here so
/// the security suite has one spelling.
#[must_use]
pub fn is_same_site(a: &Url, b: &Url) -> bool {
    if secure_class(a.scheme()) != secure_class(b.scheme()) {
        return false;
    }
    let (Some(ah), Some(bh)) = (a.host_str(), b.host_str()) else {
        return false;
    };
    let ah = normalise_host(&ah);
    let bh = normalise_host(&bh);
    if ah.is_empty() || bh.is_empty() {
        return false;
    }
    crate::psl::hosts_same_site(&ah, &bh)
}

// ---------------------------------------------------------------------------
// Mixed content (Fetch §8.9 / Mixed Content §3)
// ---------------------------------------------------------------------------

/// The mixed-content verdict for a request from `document` to
/// `request`:
///
/// - **Allowed**: same scheme, or the request is `https`/`wss`
///   (secure upgrade is always fine), or the document is not a
///   secure context (a plain-http document has no mixed-content
///   surface to protect).
/// - **Blocked**: a secure-context document (`https`/`wss`)
///   fetching a plain scheme — `http`/`ws` blocked outright
///   (a `ws:` handshake from an `https:` page is refused by
///   the WebSocket dial's security-context check, and by the
///   HTTP dial guards of M2-10).
///
/// `Optionally`-blockable is folded into Blocked here because
/// Spiral does not yet implement auto-upgrade; the honest
/// behaviour today is to refuse the insecure request, and the
/// verdict enum keeps the `Optional` variant for the upgrade
/// follow-up without changing callers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MixedContentDecision {
    /// The request may proceed.
    Allowed,
    /// The request is mixed content and must be blocked.
    Blocked,
}

impl MixedContentDecision {
    /// True when the request must be blocked.
    #[must_use]
    pub fn is_blocked(self) -> bool {
        matches!(self, Self::Blocked)
    }
}

/// The mixed-content verdict for `request` loaded from
/// `document` (both already parsed; relative resolution is the
/// caller's job).
#[must_use]
pub fn mixed_content_decision(document: &Url, request: &Url) -> MixedContentDecision {
    if !matches!(document.scheme(), "https" | "wss") {
        return MixedContentDecision::Allowed;
    }
    if matches!(request.scheme(), "https" | "wss") {
        return MixedContentDecision::Allowed;
    }
    // Include the data:/blob:/about: schemes that resolve in
    // the document's own secure context — they inherit the
    // document scheme for mixed-content purposes.
    if matches!(request.scheme(), "data" | "blob" | "about") {
        return MixedContentDecision::Allowed;
    }
    MixedContentDecision::Blocked
}

// ---------------------------------------------------------------------------
// HSTS (RFC 9110-adjacent; RFC 6797)
// ---------------------------------------------------------------------------

/// One `Strict-Transport-Security` policy.
///
/// Parsed from the response header; fields follow RFC 6797
/// §6.1: `max-age` is mandatory and malformed values cause the
/// whole header to be ignored (the spec's behaviour), while
/// unknown directives are parsed and ignored rather than
/// failing the parse.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HstsPolicy {
    /// `max-age` in seconds (`0` deletes the host's entry — the
    /// browser must also forget stored sub-domain state).
    pub max_age: Duration,
    /// `includeSubDomains` — the policy covers every sub-domain
    /// of the header's host.
    pub include_subdomains: bool,
    /// `preload` — the opt-in to the browser-shipped preload
    /// list. Spiral does not ship a preload list today; the
    /// field is parsed and reported so header handling stays
    /// observable, but nothing consults it.
    pub preload: bool,
}

/// Parse a `Strict-Transport-Security` header value. `None` is
/// returned when the mandatory `max-age` is absent or malformed
/// (RFC 6797: the header is then ignored entirely — including
/// not starting preload registration). Directive names are
/// case-insensitive; values may be quoted.
#[must_use]
pub fn parse_hsts(value: &str) -> Option<HstsPolicy> {
    let mut max_age: Option<Duration> = None;
    let mut include_subdomains = false;
    let mut preload = false;
    let mut seen_max_age = false;
    for part in value.split(';') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let (name, raw_value) = match part.split_once('=') {
            Some((n, v)) => (n.trim().to_ascii_lowercase(), v.trim().trim_matches('"')),
            None => (part.to_ascii_lowercase(), ""),
        };
        match name.as_str() {
            "max-age" => {
                if seen_max_age {
                    // Duplicate mandatory directive: RFC 6797
                    // says ignore the header.
                    return None;
                }
                seen_max_age = true;
                // RFC 6797 §6.1: digits only; `123.4`, `-1`,
                // `12a` all make the whole header invalid.
                if raw_value.is_empty() || !raw_value.bytes().all(|b| b.is_ascii_digit()) {
                    return None;
                }
                let seconds: u64 = raw_value.parse().ok()?;
                max_age = Some(Duration::from_secs(seconds));
            }
            "includesubdomains" => include_subdomains = true,
            "preload" => preload = true,
            _ => {}
        }
    }
    Some(HstsPolicy {
        max_age: max_age?,
        include_subdomains,
        preload,
    })
}

/// An in-memory HSTS host store. The production store persists
/// beside the cookie jar; this type is the decision surface
/// (process it, consult it) with an injectable clock so tests
/// pin expiry deterministically.
///
/// Expiry semantics: a policy established at `now0` with
/// `max_age` covers `[now0, now0 + max_age)`. `max-age=0`
/// deletes the entry (and, with `includeSubDomains`, any
/// sub-domain-only entries it previously covered are rederived
/// from their own stored policies — deletion only removes the
/// exact-host entry, matching RFC 6797 §6.1).
#[derive(Debug, Clone, Default)]
pub struct HstsStore {
    entries: HashMap<String, (HstsPolicy, Duration)>,
}

impl HstsStore {
    /// An empty store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Record `policy` for `host`, established `age` ago.
    /// `age` is elapsed host-time (the process monotonic
    /// clock's reading when the header arrived); a policy whose
    /// `max_age` is already exhausted by `age` is stored as
    /// already-expired and answers `false` on consult.
    /// `max-age=0` removes the exact-host entry.
    pub fn store(&mut self, host: &str, policy: HstsPolicy, now: Duration) {
        let key = normalise_host(host);
        if policy.max_age.is_zero() {
            self.entries.remove(&key);
            return;
        }
        self.entries.insert(key, (policy, now));
    }

    /// Whether traffic to `host` must be forced to `https` at
    /// `now`, and whether the covering policy includes
    /// sub-domains (the exact-host match is checked first; the
    /// sub-domain walk only consults entries whose
    /// `includeSubDomains` was set).
    ///
    /// An expired exact-host entry is treated as absent
    /// (RFC 6797: an expired policy is ignored), so the
    /// sub-domain walk still runs — a stale short-lived host
    /// policy must never shadow a live ancestor
    /// `includeSubDomains` policy. `prune_expired` is hygiene
    /// only; consult never depends on it.
    #[must_use]
    pub fn should_upgrade(&self, host: &str, now: Duration) -> bool {
        let h = normalise_host(host);
        // Exact host first (including its own includeSubDomains).
        // Expired entries fall through: ignored, not shadowing.
        if let Some((policy, established)) = self.entries.get(&h) {
            if now.saturating_sub(*established) < policy.max_age {
                return true;
            }
        }
        if is_ip_host(&h) {
            return false;
        }
        // Sub-domain walk: any ancestor entry with
        // includeSubDomains covers this host. IP-literal hosts
        // never match a sub-domain entry (they have no
        // sub-domains), and an IP policy host never covers
        // anything but itself.
        let mut ancestor = h.clone();
        while let Some(dot) = ancestor.find('.') {
            ancestor = ancestor[dot + 1..].to_string();
            if ancestor.is_empty() || is_ip_host(&ancestor) {
                break;
            }
            if let Some((policy, established)) = self.entries.get(&ancestor) {
                if policy.include_subdomains && now.saturating_sub(*established) < policy.max_age {
                    return true;
                }
            }
        }
        false
    }

    /// Number of stored host entries (inspection/debug).
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the store holds no entries.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Drop expired entries at `now` (hygiene; consult already
    /// answers `false` for them).
    pub fn prune_expired(&mut self, now: Duration) {
        self.entries
            .retain(|_, (policy, established)| now.saturating_sub(*established) < policy.max_age);
    }

    /// Snapshot the live entries for persistence (M3-22): each
    /// entry carries its policy plus an absolute wall-clock
    /// expiry (`now_unix_secs + remaining`), so a restored
    /// store decays across restarts instead of resurrecting
    /// expired policies. Expired entries are dropped. Sorted
    /// by host for a deterministic file format.
    #[must_use]
    pub fn snapshot(&self, now: Duration, now_unix_secs: u64) -> Vec<HstsSnapshotEntry> {
        let mut out: Vec<HstsSnapshotEntry> = self
            .entries
            .iter()
            .filter_map(|(host, (policy, established))| {
                let elapsed = now.saturating_sub(*established);
                let remaining = policy.max_age.checked_sub(elapsed)?;
                Some(HstsSnapshotEntry {
                    host: host.clone(),
                    max_age_secs: policy.max_age.as_secs(),
                    include_subdomains: policy.include_subdomains,
                    preload: policy.preload,
                    expires_unix_secs: now_unix_secs.saturating_add(remaining.as_secs()),
                })
            })
            .collect();
        out.sort_by(|a, b| a.host.cmp(&b.host));
        out
    }

    /// Restore a store from snapshot entries (M3-22): entries
    /// whose wall-clock expiry has passed are dropped; the
    /// monotonic establishment time is reconstructed from the
    /// remaining lifetime (saturating at zero on a fresh
    /// process clock, which can only *extend* a policy toward
    /// its full max-age — the safe direction for HSTS).
    #[must_use]
    pub fn restore(entries: &[HstsSnapshotEntry], now: Duration, now_unix_secs: u64) -> Self {
        let mut store = Self::new();
        for entry in entries {
            let Some(remaining_secs) = entry.expires_unix_secs.checked_sub(now_unix_secs) else {
                continue;
            };
            if remaining_secs == 0 || entry.max_age_secs == 0 {
                continue;
            }
            let elapsed_secs = entry
                .max_age_secs
                .saturating_sub(remaining_secs.min(entry.max_age_secs));
            store.store(
                &entry.host,
                HstsPolicy {
                    max_age: Duration::from_secs(entry.max_age_secs),
                    include_subdomains: entry.include_subdomains,
                    preload: entry.preload,
                },
                now.saturating_sub(Duration::from_secs(elapsed_secs)),
            );
        }
        store
    }
}

/// One persisted HSTS entry (M3-22): the wire-independent
/// snapshot shape [`HstsStore::snapshot`] produces and
/// [`HstsStore::restore`] consumes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HstsSnapshotEntry {
    /// Normalised host the policy covers.
    pub host: String,
    /// Policy `max-age` in seconds.
    pub max_age_secs: u64,
    /// `includeSubDomains` flag.
    pub include_subdomains: bool,
    /// `preload` flag (parsed/reported only, as in `HstsPolicy`).
    pub preload: bool,
    /// Absolute wall-clock expiry (unix seconds).
    pub expires_unix_secs: u64,
}

/// Encode snapshot entries to the on-disk text format (M3-22):
/// one `host<TAB>max_age_secs<TAB>expires_unix_secs<TAB>flags`
/// line per entry (flags bits: 1 = includeSubDomains,
/// 2 = preload). Deliberately dependency-free and strict —
/// [`decode_hsts_snapshot`] refuses the whole file on any
/// malformed line rather than guessing.
#[must_use]
pub fn encode_hsts_snapshot(entries: &[HstsSnapshotEntry]) -> String {
    let mut out = String::new();
    for entry in entries {
        let mut flags = 0u64;
        if entry.include_subdomains {
            flags |= 1;
        }
        if entry.preload {
            flags |= 2;
        }
        out.push_str(&format!(
            "{}\t{}\t{}\t{}\n",
            entry.host, entry.max_age_secs, entry.expires_unix_secs, flags
        ));
    }
    out
}

/// Decode [`encode_hsts_snapshot`] output. `None` on any
/// malformed line (wrong field count, unparseable numbers,
/// flags outside the defined bits, or a host with characters
/// outside the host grammar) — callers start from an empty
/// store and log, never partially trust a corrupt file.
#[must_use]
pub fn decode_hsts_snapshot(text: &str) -> Option<Vec<HstsSnapshotEntry>> {
    let mut out = Vec::new();
    for line in text.lines() {
        if line.is_empty() {
            continue;
        }
        let mut fields = line.split('\t');
        let host = fields.next()?;
        let max_age_secs: u64 = fields.next()?.parse().ok()?;
        let expires_unix_secs: u64 = fields.next()?.parse().ok()?;
        let flags: u64 = fields.next()?.parse().ok()?;
        if fields.next().is_some() || flags > 3 || !valid_snapshot_host(host) {
            return None;
        }
        out.push(HstsSnapshotEntry {
            host: host.to_string(),
            max_age_secs,
            include_subdomains: flags & 1 == 1,
            preload: flags & 2 == 2,
            expires_unix_secs,
        });
    }
    Some(out)
}

/// Union two HSTS snapshots by host (M3-22 review): for a host
/// present in both, the entry with the later wall-clock expiry
/// wins. This is the merge a renderer process applies between
/// its in-memory store and the on-disk snapshot before writing,
/// so entries recorded by *other* renderer processes since this
/// process loaded are never dropped by a wholesale overwrite.
/// Output is sorted by host, like [`HstsStore::snapshot`].
#[must_use]
pub fn merge_hsts_snapshots(
    a: &[HstsSnapshotEntry],
    b: &[HstsSnapshotEntry],
) -> Vec<HstsSnapshotEntry> {
    let mut by_host: std::collections::HashMap<String, HstsSnapshotEntry> =
        std::collections::HashMap::new();
    for entry in a.iter().chain(b.iter()) {
        by_host
            .entry(entry.host.clone())
            .and_modify(|existing| {
                if entry.expires_unix_secs > existing.expires_unix_secs {
                    *existing = entry.clone();
                }
            })
            .or_insert_with(|| entry.clone());
    }
    let mut out: Vec<HstsSnapshotEntry> = by_host.into_values().collect();
    out.sort_by(|x, y| x.host.cmp(&y.host));
    out
}

/// Host grammar for the snapshot format: the normalised hosts
/// `HstsStore` keys use (lowercase ASCII letters/digits plus
/// `.`, `-`, `_`, `:`, `[`, `]` for ports/literals).
fn valid_snapshot_host(host: &str) -> bool {
    !host.is_empty()
        && host.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b':' | b'[' | b']')
        })
}

/// Rewrite a plain-scheme URL to its secure counterpart under
/// HSTS: `http://` → `https://` and (M3-07) `ws://` → `wss://`.
/// Returns the rewritten URL when [`HstsStore::should_upgrade`]
/// holds for its host; otherwise returns the input unchanged.
/// Default ports (`80`/`443` elided for http/ws) become the
/// secure defaults — an explicit non-default port is preserved,
/// per RFC 6797 §6.2.1, and re-elided by the parser when it
/// becomes the secure scheme's default.
#[must_use]
pub fn hsts_rewrite(url: &Url, store: &HstsStore, now: Duration) -> Url {
    let secure_scheme = match url.scheme() {
        "http" => "https",
        "ws" => "wss",
        _ => return url.clone(),
    };
    let Some(host) = url.host_str() else {
        return url.clone();
    };
    if !store.should_upgrade(&host, now) {
        return url.clone();
    }
    let mut text = url.to_string();
    // The scheme is exactly the matched token (the parser
    // normalises case), so a prefix-range replace is exact.
    text.replace_range(..url.scheme().len(), secure_scheme);
    Url::parse(&text).unwrap_or_else(|_| url.clone())
}

// ---------------------------------------------------------------------------
// Referrer-Policy (Referrer Policy §5)
// ---------------------------------------------------------------------------

/// A `Referrer-Policy` value. The spec default when the header
/// is absent or unrecognised is `Strict-Origin-When-Cross-Origin`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ReferrerPolicy {
    /// Never send a referrer.
    NoReferrer,
    /// Send the full URL (fragment stripped) only same-origin.
    NoReferrerWhenDowngrade,
    /// Send the origin only (no path/query) cross-origin; full
    /// URL same-origin; nothing on https→http downgrade.
    Origin,
    /// Send origin-only cross-origin and on downgrade alike;
    /// full URL same-origin. Weaker than [`ReferrerPolicy::Origin`]
    /// in that a downgrade still leaks the origin.
    OriginWhenCrossOrigin,
    /// Origin-only always (same- or cross-origin).
    SameOrigin,
    /// Full URL everywhere except on downgrade (origin-only on
    /// downgrade). The classic strong default.
    StrictOrigin,
    /// [`ReferrerPolicy::StrictOrigin`] plus full URL
    /// same-origin.
    #[default]
    StrictOriginWhenCrossOrigin,
    /// Full URL always (fragment stripped for browsing context
    /// navigations; kept verbatim for `Referer` on subresource
    /// requests — see [`referrer_header`]).
    UnsafeUrl,
}

impl ReferrerPolicy {
    /// Parse a single token (case-insensitive, surrounding
    /// whitespace ignored). Returns `None` for unrecognised
    /// values — the caller applies the spec default
    /// ([`ReferrerPolicy::StrictOriginWhenCrossOrigin`]) only
    /// for absent/empty headers, and treats an unrecognised
    /// token as the spec says: the header is ignored, which
    /// for an explicit-but-unknown value also resolves to the
    /// default. [`referrer_policy_from_header`] holds that
    /// whole rule; this parser stays literal.
    #[must_use]
    pub fn parse(token: &str) -> Option<Self> {
        match token.trim().to_ascii_lowercase().as_str() {
            "no-referrer" => Some(Self::NoReferrer),
            "no-referrer-when-downgrade" => Some(Self::NoReferrerWhenDowngrade),
            "origin" => Some(Self::Origin),
            "origin-when-cross-origin" => Some(Self::OriginWhenCrossOrigin),
            "same-origin" => Some(Self::SameOrigin),
            "strict-origin" => Some(Self::StrictOrigin),
            "strict-origin-when-cross-origin" => Some(Self::StrictOriginWhenCrossOrigin),
            "unsafe-url" => Some(Self::UnsafeUrl),
            _ => None,
        }
    }

    /// The spec token (`no-referrer`, …).
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NoReferrer => "no-referrer",
            Self::NoReferrerWhenDowngrade => "no-referrer-when-downgrade",
            Self::Origin => "origin",
            Self::OriginWhenCrossOrigin => "origin-when-cross-origin",
            Self::SameOrigin => "same-origin",
            Self::StrictOrigin => "strict-origin",
            Self::StrictOriginWhenCrossOrigin => "strict-origin-when-cross-origin",
            Self::UnsafeUrl => "unsafe-url",
        }
    }
}

/// Resolve a `Referrer-Policy` header value (possibly a
/// comma-separated list; the last recognised token wins per
/// spec) to a policy. Absent/empty/unrecognised resolves to
/// the spec default `strict-origin-when-cross-origin`.
#[must_use]
pub fn referrer_policy_from_header(value: Option<&str>) -> ReferrerPolicy {
    let Some(value) = value else {
        return ReferrerPolicy::StrictOriginWhenCrossOrigin;
    };
    let mut resolved: Option<ReferrerPolicy> = None;
    for token in value.split(',') {
        if let Some(p) = ReferrerPolicy::parse(token) {
            resolved = Some(p);
        }
    }
    resolved.unwrap_or(ReferrerPolicy::StrictOriginWhenCrossOrigin)
}

/// The `Referer` header value for a request from `document`
/// (the referring page) to `request`, under `policy`.
/// `referrer` is the document URL; userinfo and fragment are
/// always stripped (Referrer Policy §5.2 steps 1–2: the
/// fragment never leaves the page except under `unsafe-url`
/// from a non-navigating context; this helper strips the
/// fragment always and userinfo always, which is the
/// conservative reading shared by every policy).
///
/// Returns `None` when no referrer may be sent.
#[must_use]
pub fn referrer_header(document: &Url, request: &Url, policy: ReferrerPolicy) -> Option<String> {
    // Downgrade: https document → http request.
    let downgrade = secure_class(document.scheme()) && !secure_class(request.scheme());
    let same_origin = is_same_origin(document, request);
    let full = strip_fragment_and_userinfo(document);
    let origin_only = serialise_origin_with_slash(document);
    match policy {
        ReferrerPolicy::NoReferrer => None,
        ReferrerPolicy::NoReferrerWhenDowngrade => {
            if downgrade {
                None
            } else {
                Some(full)
            }
        }
        ReferrerPolicy::Origin => {
            if downgrade {
                None
            } else {
                Some(origin_only)
            }
        }
        ReferrerPolicy::OriginWhenCrossOrigin => {
            if same_origin {
                Some(full)
            } else {
                Some(origin_only)
            }
        }
        ReferrerPolicy::SameOrigin => {
            if same_origin {
                Some(full)
            } else {
                None
            }
        }
        ReferrerPolicy::StrictOrigin => {
            if downgrade {
                None
            } else {
                Some(origin_only)
            }
        }
        ReferrerPolicy::StrictOriginWhenCrossOrigin => {
            if downgrade {
                None
            } else if same_origin {
                Some(full)
            } else {
                Some(origin_only)
            }
        }
        ReferrerPolicy::UnsafeUrl => Some(full),
    }
}

/// The `Origin` header value for an actual request (Fetch
/// §3.2, "append a request `Origin` header").
///
/// `serialized_origin` is the request origin already
/// serialised with redirect taint applied by the caller (the
/// document origin, or the literal `null` once tainted).
/// `cors_mode` models a CORS-mode request (response tainting
/// "`cors`" in Fetch terms, or mode "`cors`"): its origin is
/// appended unchanged, whatever the referrer policy and
/// whatever the method. Otherwise the header is appended only
/// for methods other than `GET`/`HEAD`, and a non-`cors` mode
/// then consults the referrer policy:
///
/// - `no-referrer`: the value is `null`;
/// - `no-referrer-when-downgrade`, `strict-origin` and
///   `strict-origin-when-cross-origin`: `null` when the
///   document origin is `https` and the request scheme is not
///   `https`;
/// - `same-origin`: `null` when the document origin is not
///   same origin with the current request URL;
/// - every other policy (`origin`, `origin-when-cross-origin`,
///   `unsafe-url`): unchanged.
///
/// Returns `None` when no header is appended (a non-CORS
/// `GET`/`HEAD`).
#[must_use]
pub fn origin_header_value(
    document: &Url,
    request: &Url,
    serialized_origin: &str,
    referrer_policy: ReferrerPolicy,
    cors_mode: bool,
    get_or_head: bool,
) -> Option<String> {
    if cors_mode {
        return Some(serialized_origin.to_string());
    }
    if get_or_head {
        return None;
    }
    let value = match referrer_policy {
        ReferrerPolicy::NoReferrer => "null",
        ReferrerPolicy::NoReferrerWhenDowngrade
        | ReferrerPolicy::StrictOrigin
        | ReferrerPolicy::StrictOriginWhenCrossOrigin => {
            if document.scheme() == "https" && request.scheme() != "https" {
                "null"
            } else {
                serialized_origin
            }
        }
        ReferrerPolicy::SameOrigin => {
            if is_same_origin(document, request) {
                serialized_origin
            } else {
                "null"
            }
        }
        ReferrerPolicy::Origin
        | ReferrerPolicy::OriginWhenCrossOrigin
        | ReferrerPolicy::UnsafeUrl => serialized_origin,
    };
    Some(value.to_string())
}

/// The document URL with fragment and userinfo removed (the
/// "full" referrer form).
fn strip_fragment_and_userinfo(url: &Url) -> String {
    let mut text = url.to_string();
    if let Some(hash) = text.find('#') {
        text.truncate(hash);
    }
    // Userinfo removal: `scheme://user:pass@host/...` →
    // `scheme://host/...`. Operates on the authority only.
    if let Some(authority_start) = text.find("://") {
        let after = authority_start + 3;
        let authority_end = text[after..]
            .find(['/', '?'])
            .map(|i| after + i)
            .unwrap_or(text.len());
        if let Some(at) = text[after..authority_end].rfind('@') {
            let at = after + at;
            text.drain(after..=at);
        }
    }
    text
}

/// The origin-only referrer form: serialised origin with a
/// trailing slash (`https://example.com/`).
fn serialise_origin_with_slash(url: &Url) -> String {
    match (url.scheme(), url.host_str(), url.port()) {
        (scheme, Some(host), Some(port)) => format!("{scheme}://{host}:{port}/"),
        (scheme, Some(host), None) => format!("{scheme}://{host}/"),
        _ => "null".to_string(),
    }
}

// ---------------------------------------------------------------------------
// Permissions-Policy (Permissions Policy §5)
// ---------------------------------------------------------------------------

/// One allow-list entry of a feature directive: `self`,
/// `src`, `*`, or an explicit origin literal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AllowListEntry {
    /// `self` — the origin of the document the policy applies to.
    Self_,
    /// `src` — the origin of the iframe's `src` (embedding
    /// context); for a top-level document, same as `self`.
    Src,
    /// `*` — any origin.
    Star,
    /// An explicit origin literal (`https://example.com`).
    Origin(String),
}

/// Parsed `Permissions-Policy` header: feature name → allow-list.
///
/// Grammar subset (documented, no silent drops): the header is
/// a comma-separated list of `feature=allowlist` directives,
/// where the allowlist is `*`, `self`, `src`, an origin literal,
/// or a parenthesised space-separated list of those. A feature
/// written without `=` (or with an empty allowlist) is
/// `none` semantics in the spec's parsing (the feature is
/// disabled everywhere) — modelled here as an empty allowlist,
/// **not** skipped, so a typo'd `camera=` cannot become
/// "camera allowed by default". Duplicate features: the first
/// directive wins (spec: later duplicates are ignored).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PermissionsPolicy {
    entries: HashMap<String, Vec<AllowListEntry>>,
}

impl PermissionsPolicy {
    /// Parse a header value. Never fails: malformed fragments
    /// map to the documented empty-allowlist (deny-all) reading
    /// for that feature. Directive names are lowercased.
    #[must_use]
    pub fn parse(value: &str) -> Self {
        let mut entries: HashMap<String, Vec<AllowListEntry>> = HashMap::new();
        for directive in split_top_level_commas(value) {
            let directive = directive.trim();
            if directive.is_empty() {
                continue;
            }
            let (name, allowlist) = match directive.split_once('=') {
                Some((n, rest)) => (n.trim().to_ascii_lowercase(), rest.trim()),
                None => (directive.to_ascii_lowercase(), ""),
            };
            if name.is_empty() || entries.contains_key(&name) {
                continue;
            }
            entries.insert(name, parse_allowlist(allowlist));
        }
        Self { entries }
    }

    /// Whether `feature` is allowed for a request from
    /// `origin_serialised` in a document whose self-origin is
    /// `self_origin` and whose frame-src origin is `src_origin`.
    /// Absent feature → the spec default, which differs per
    /// feature; this helper's contract is the *header* surface:
    /// an absent feature is **denied** ("not mentioned ⇒ not
    /// granted") because a security decision must not default to
    /// allow. Callers wanting a feature's built-in default use
    /// [`PermissionsPolicy::is_allowed_with_default`].
    #[must_use]
    pub fn is_allowed(
        &self,
        feature: &str,
        origin_serialised: &str,
        self_origin: &str,
        src_origin: &str,
    ) -> bool {
        let Some(list) = self.entries.get(&feature.to_ascii_lowercase()) else {
            return false;
        };
        allowlist_matches(list, origin_serialised, self_origin, src_origin)
    }

    /// [`PermissionsPolicy::is_allowed`] with an explicit
    /// built-in default for absent features (the caller's
    /// feature table supplies it).
    #[must_use]
    pub fn is_allowed_with_default(
        &self,
        feature: &str,
        origin_serialised: &str,
        self_origin: &str,
        src_origin: &str,
        default_allowed: bool,
    ) -> bool {
        if self.entries.contains_key(&feature.to_ascii_lowercase()) {
            self.is_allowed(feature, origin_serialised, self_origin, src_origin)
        } else {
            default_allowed
        }
    }

    /// The allow-list for `feature`, if the header named it.
    #[must_use]
    pub fn allowlist(&self, feature: &str) -> Option<&[AllowListEntry]> {
        self.entries
            .get(&feature.to_ascii_lowercase())
            .map(Vec::as_slice)
    }

    /// Whether the header named `feature` at all.
    #[must_use]
    pub fn declares(&self, feature: &str) -> bool {
        self.entries.contains_key(&feature.to_ascii_lowercase())
    }
}

/// Split on commas that are not inside parentheses (allow-list
/// groups are parenthesised).
fn split_top_level_commas(value: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut depth: i32 = 0;
    let mut current = String::new();
    for c in value.chars() {
        match c {
            '(' => {
                depth += 1;
                current.push(c);
            }
            ')' => {
                depth = depth.saturating_sub(1);
                current.push(c);
            }
            ',' if depth == 0 => {
                out.push(std::mem::take(&mut current));
            }
            _ => current.push(c),
        }
    }
    if !current.trim().is_empty() || !out.is_empty() {
        out.push(current);
    }
    out
}

/// Parse one allowlist text: `*`, `self`, `src`, an origin
/// literal, or `(entry entry …)`. Empty text → deny-all.
fn parse_allowlist(text: &str) -> Vec<AllowListEntry> {
    let text = text.trim();
    if text.is_empty() {
        return Vec::new();
    }
    if text.starts_with('(') && text.ends_with(')') && text.len() >= 2 {
        let inner = text[1..text.len() - 1].trim();
        if inner.is_empty() {
            return Vec::new();
        }
        return inner
            .split_whitespace()
            .map(parse_allowlist_entry)
            .collect();
    }
    vec![parse_allowlist_entry(text)]
}

fn parse_allowlist_entry(token: &str) -> AllowListEntry {
    // Origin literals may be written quoted (`"https://x"`) in
    // the header serialisation; keywords are bare. Normalise
    // by stripping surrounding double quotes before matching.
    let token = token.trim_matches('"');
    match token {
        "*" => AllowListEntry::Star,
        "self" => AllowListEntry::Self_,
        "src" => AllowListEntry::Src,
        other if other.contains("://") => AllowListEntry::Origin(other.to_string()),
        // Unrecognised tokens are kept as origin literals: they
        // simply never match a real serialised origin, which is
        // the deny-all-reading the parser promises above.
        other => AllowListEntry::Origin(other.to_string()),
    }
}

fn allowlist_matches(
    list: &[AllowListEntry],
    origin_serialised: &str,
    self_origin: &str,
    src_origin: &str,
) -> bool {
    list.iter().any(|entry| match entry {
        AllowListEntry::Star => true,
        AllowListEntry::Self_ => origin_serialised == self_origin,
        AllowListEntry::Src => origin_serialised == src_origin,
        AllowListEntry::Origin(literal) => origin_serialised == literal.as_str(),
    })
}

// ---------------------------------------------------------------------------
// COOP / COEP / CORP (COOP §2, COEP §2, CORP §2)
// ---------------------------------------------------------------------------

/// `Cross-Origin-Opener-Policy` value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoopValue {
    /// `unsafe-none` (the default): no opener isolation.
    UnsafeNone,
    /// `same-origin-allow-popups`: sever the opener except for
    /// popups the page itself creates.
    SameOriginAllowPopups,
    /// `same-origin`: sever the opener link entirely; the
    /// document gets its own browsing-context group.
    SameOrigin,
}

impl CoopValue {
    /// Parse the header token (case-insensitive). Unknown
    /// values fall back to `unsafe-none` (the spec's
    /// "unrecognised ⇒ default" rule — COOP degrades to no
    /// isolation rather than breaking the load).
    #[must_use]
    pub fn parse(token: &str) -> Self {
        match token.trim().to_ascii_lowercase().as_str() {
            "same-origin" => Self::SameOrigin,
            "same-origin-allow-popups" => Self::SameOriginAllowPopups,
            _ => Self::UnsafeNone,
        }
    }

    /// The header token.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::UnsafeNone => "unsafe-none",
            Self::SameOriginAllowPopups => "same-origin-allow-popups",
            Self::SameOrigin => "same-origin",
        }
    }
}

/// The cross-origin isolation verdict for a document, from its
/// COOP and COEP headers. Cross-origin isolation (needed for
/// `SharedArrayBuffer` and precise timers) requires
/// `COOP: same-origin` **and** `COEP: require-corp` (or
/// `credentialless`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CrossOriginIsolation {
    /// Not isolated: `window.crossOriginIsolated` is false.
    NotIsolated,
    /// Isolated: both policies present in the required form.
    Isolated,
}

/// Whether a document's COOP/COEP pair cross-origin-isolates it.
#[must_use]
pub fn cross_origin_isolation(coop: CoopValue, coep: &str) -> CrossOriginIsolation {
    let coep_ok = matches!(
        coep.trim().to_ascii_lowercase().as_str(),
        "require-corp" | "credentialless"
    );
    if matches!(coop, CoopValue::SameOrigin) && coep_ok {
        CrossOriginIsolation::Isolated
    } else {
        CrossOriginIsolation::NotIsolated
    }
}

/// The `Cross-Origin-Embedder-Policy` verdict for a subresource
/// fetch from a document carrying `coep`.
///
// COEP `require-corp`: a cross-origin subresource is blocked
// unless the response carries a CORP header allowing this
// document (`same-origin`, `same-site`, or `cross-origin`
// matching the fetch relationship), or carries
// `Cross-Origin-Resource-Policy: cross-origin`. Same-origin
// fetches are never blocked by COEP.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoepDecision {
    /// The fetch may proceed (or COEP is absent).
    Allowed,
    /// Blocked: cross-origin `require-corp` fetch without a
    /// CORP grant.
    Blocked,
}

/// Decide a COEP-restricted fetch. `coep` is the document's
/// header value (`""`/absent → allowed); `same_origin` and
/// `same_site` describe the document/resource relationship;
/// `corp` is the response's CORP header value, when present.
/// Under `require-corp`, a cross-origin fetch needs a CORP
/// grant that covers this relationship (`same-site` covers a
/// same-site fetch, `cross-origin` covers any). `credentialless`
/// allows the credentialless variant of the fetch instead,
/// which the caller models by passing `corp` as present-with-
/// `cross-origin` semantics — here it is treated as
/// `require-corp` (see module docs).
#[must_use]
pub fn coep_decision(
    coep: &str,
    same_origin: bool,
    same_site: bool,
    corp: Option<&str>,
) -> CoepDecision {
    let coep = coep.trim().to_ascii_lowercase();
    if same_origin || matches!(coep.as_str(), "" | "unsafe-none") {
        return CoepDecision::Allowed;
    }
    // The CORP value decides. An absent header under
    // require-corp blocks (the resource granted nothing).
    let covered = match corp {
        Some(value) => match value.trim().to_ascii_lowercase().as_str() {
            "cross-origin" => true,
            "same-site" => same_site,
            _ => false,
        },
        None => false,
    };
    if covered {
        CoepDecision::Allowed
    } else {
        CoepDecision::Blocked
    }
}

/// Resolve a `Cross-Origin-Resource-Policy` header: the
/// decision for a fetch of this resource by a document of
/// `requester_origin` from `resource_origin`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CorpDecision {
    /// Allowed.
    Allowed,
    /// Blocked (CORP violation).
    Blocked,
}

/// The CORP verdict. A resource without a CORP header is
/// allowed for same-origin and same-site fetchers (CORP only
/// restricts cross-site embedding when the header is present;
/// `coep_decision` above separately demands the header exist
/// for cross-origin `require-corp` documents — the two checks
/// compose at the call site).
#[must_use]
pub fn corp_decision(corp: Option<&str>, same_origin: bool, same_site: bool) -> CorpDecision {
    let Some(value) = corp else {
        return CorpDecision::Allowed;
    };
    match value.trim().to_ascii_lowercase().as_str() {
        "same-origin" => {
            if same_origin {
                CorpDecision::Allowed
            } else {
                CorpDecision::Blocked
            }
        }
        "same-site" => {
            if same_origin || same_site {
                CorpDecision::Allowed
            } else {
                CorpDecision::Blocked
            }
        }
        "cross-origin" => CorpDecision::Allowed,
        // Unknown values are ignored by the spec (treated as
        // absent) — never fail-open *and* never fail-closed on a
        // typo: absent is the documented reading.
        _ => CorpDecision::Allowed,
    }
}

// ---------------------------------------------------------------------------
// CORS family (Fetch §3 CORS protocol)
// ---------------------------------------------------------------------------

/// Whether `method` is a CORS-safelisted method (`GET`, `HEAD`,
/// `POST` — Fetch §2.2.2.1). Case-sensitive by spec: methods are
/// sent normalised and compared uppercased by callers.
#[must_use]
pub fn is_safelisted_method(method: &str) -> bool {
    matches!(method, "GET" | "HEAD" | "POST")
}

/// Whether `name` (lowercased) is a CORS-safelisted response
/// header. The safelist is the simple-header set a cross-origin
/// response may carry without `Access-Control-Expose-Headers`:
/// `Cache-Control`, `Content-Language`, `Content-Length`,
/// `Content-Type` (with a safelisted media type — see
/// [`is_safelisted_content_type`]), `Expires`, `Last-Modified`,
/// `Pragma`.
#[must_use]
pub fn is_safelisted_response_header(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "cache-control"
            | "content-language"
            | "content-length"
            | "content-type"
            | "expires"
            | "last-modified"
            | "pragma"
    )
}

/// Whether `content_type` is a safelisted content type for a
/// simple (no-preflight) request: the three historical form
/// types. The media type essences are compared case-insensitively
/// with parameters stripped.
#[must_use]
pub fn is_safelisted_content_type(content_type: &str) -> bool {
    let essence = content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    matches!(
        essence.as_str(),
        "application/x-www-form-urlencoded" | "multipart/form-data" | "text/plain"
    )
}

/// Whether a request is a CORS "simple request" (no preflight):
/// safelisted method and only safelisted request headers
/// (`accept`, `accept-language`, `content-language`,
/// `content-type` with a safelisted value — range headers are
/// handled by the caller, none exist in the M1 slice).
/// Headers supplied as `(name, value)` pairs.
#[must_use]
pub fn is_simple_request(method: &str, headers: &[(String, String)]) -> bool {
    if !is_safelisted_method(method) {
        return false;
    }
    for (name, value) in headers {
        let name = name.to_ascii_lowercase();
        match name.as_str() {
            "accept" | "accept-language" | "content-language" => {}
            "content-type" => {
                if !is_safelisted_content_type(value) {
                    return false;
                }
            }
            _ => return false,
        }
    }
    true
}

/// The preflight verdict for a non-simple cross-origin fetch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CorsPreflightVerdict {
    /// The preflight response authorises this request.
    Allowed,
    /// Refused, with the reason the response did not authorise.
    Refused(String),
}

/// Check a CORS preflight response against the pending request.
/// `request_headers` carries the response headers (any case);
/// `origin` is the request's `Origin` serialisation; `method`
/// and `header_names` (as sent, lowercased by the caller) are
/// what the preflight must cover.
///
/// Rules (Fetch §3.2.5): `Access-Control-Allow-Origin` must be
/// the exact origin or `*` (with credentials, `*` is refused —
/// the wildcard never satisfies a credentialed request);
/// credentialed requests additionally require
/// `Access-Control-Allow-Credentials: true`; the method must
/// appear in `Access-Control-Allow-Methods`; every request
/// header the caller lists must appear in
/// `Access-Control-Allow-Headers` unless it is safelisted by
/// name regardless of value (`Accept`, `Accept-Language`,
/// `Content-Language`). `Content-Type` is deliberately not
/// exempted here: safelisting depends on its value, and
/// callers list the name only when the value is
/// non-safelisted, so coverage must be demanded (M3-07 review
/// round 1).
#[must_use]
pub fn check_preflight(
    response_headers: &[(String, String)],
    origin: &str,
    method: &str,
    header_names: &[String],
    credentials: bool,
) -> CorsPreflightVerdict {
    let Some(acao) = header_value(response_headers, "access-control-allow-origin") else {
        return CorsPreflightVerdict::Refused(
            "missing Access-Control-Allow-Origin on preflight response".to_string(),
        );
    };
    if !cors_origin_allowed(acao, origin, credentials) {
        return CorsPreflightVerdict::Refused(format!(
            "Access-Control-Allow-Origin {acao:?} does not authorise origin {origin:?}"
        ));
    }
    // Fetch §3.2.5: a credentialed request needs the explicit
    // credentials grant, not merely a matching origin.
    if credentials {
        let acac = header_value(response_headers, "access-control-allow-credentials")
            .unwrap_or("")
            .trim();
        if !acac.eq_ignore_ascii_case("true") {
            return CorsPreflightVerdict::Refused(
                "credentialed preflight without \
                 Access-Control-Allow-Credentials: true"
                    .to_string(),
            );
        }
    }
    let allow_methods: Vec<String> = allow_methods_of(response_headers);
    if !method_allowed(&allow_methods, method, credentials) {
        return CorsPreflightVerdict::Refused(format!(
            "method {method:?} not in Access-Control-Allow-Methods ({})",
            allow_methods.join(", ")
        ));
    }
    let allow_headers: Vec<String> = header_value(response_headers, "access-control-allow-headers")
        .unwrap_or("")
        .split(',')
        .map(|h| h.trim().to_ascii_lowercase())
        .filter(|h| !h.is_empty())
        .collect();
    for name in header_names {
        let lower = name.to_ascii_lowercase();
        if is_safelisted_request_header(&lower) {
            continue;
        }
        let covered = allow_headers.iter().any(|h| h == &lower)
            || (allow_headers.iter().any(|h| h == "*") && !credentials);
        if !covered {
            return CorsPreflightVerdict::Refused(format!(
                "header {name:?} not in Access-Control-Allow-Headers ({})",
                allow_headers.join(", ")
            ));
        }
    }
    CorsPreflightVerdict::Allowed
}

/// `Access-Control-Allow-Methods` tokens (uppercased), when
/// present. A `*` authorises any method for a
/// non-credentialed request (handled by the caller via
/// [`cors_origin_allowed`]'s credential rule — here `*` is
/// kept verbatim so callers can apply their own rule).
fn allow_methods_of(response_headers: &[(String, String)]) -> Vec<String> {
    header_value(response_headers, "access-control-allow-methods")
        .unwrap_or("")
        .split(',')
        .map(|m| m.trim().to_ascii_uppercase())
        .filter(|m| !m.is_empty())
        .collect()
}

/// Whether a preload response authorises `method` under the
/// allow-methods list, with the `*` credential rule applied:
/// `*` matches any method only when `credentials` is false.
fn method_allowed(allow_methods: &[String], method: &str, credentials: bool) -> bool {
    // Fetch §3.2.5: the preflight fails only when the method is
    // neither listed nor a CORS-safelisted method — `GET`,
    // `HEAD` and `POST` are always allowed, listed or not
    // (critical-review round 2).
    is_safelisted_method(method)
        || allow_methods
            .iter()
            .any(|m| m == method || (m == "*" && !credentials))
}

/// Whether `name` (already lowercased) is a CORS-safelisted
/// request header regardless of value (Fetch §2.2.2.1:
/// `Accept`, `Accept-Language`, `Content-Language`).
/// `Content-Type` is excluded on purpose: its safelist status
/// depends on the value, which this predicate does not see —
/// callers that listed it in `header_names` have a
/// non-safelisted value and must demand coverage.
fn is_safelisted_request_header(name_lower: &str) -> bool {
    matches!(
        name_lower,
        "accept" | "accept-language" | "content-language"
    )
}

/// Whether an `Access-Control-Allow-Origin` value authorises
/// `origin`: exact match, or `*` for a non-credentialed request.
fn cors_origin_allowed(acao: &str, origin: &str, credentials: bool) -> bool {
    let acao = acao.trim();
    acao == origin || (acao == "*" && !credentials)
}

/// The exposed-header verdict for a cross-origin response:
/// which response headers script may read, given the
/// full header list and `Access-Control-Expose-Headers`.
/// Safelisted headers are always readable; listed names are
/// readable; `*` exposes everything for non-credentialed
/// requests.
#[must_use]
pub fn exposed_headers(
    response_headers: &[(String, String)],
    expose: Option<&str>,
    credentials: bool,
) -> Vec<String> {
    let mut exposed: Vec<String> = Vec::new();
    let add = |name: &str, out: &mut Vec<String>| {
        let lower = name.to_ascii_lowercase();
        if !out.contains(&lower) {
            out.push(lower);
        }
    };
    for (name, _) in response_headers {
        if is_safelisted_response_header(name) {
            add(name, &mut exposed);
        }
    }
    if let Some(expose) = expose {
        let star = expose.trim() == "*";
        for token in expose.split(',') {
            let token = token.trim();
            if token.is_empty() {
                continue;
            }
            if star && !credentials {
                for (name, _) in response_headers {
                    add(name, &mut exposed);
                }
            } else if token.eq_ignore_ascii_case("*") && credentials {
                // `*` with credentials exposes nothing extra.
                continue;
            } else {
                add(token, &mut exposed);
            }
        }
    }
    exposed
}

/// The preflight cache duration a preflight response advertises
/// (Fetch §3.2.5 `Access-Control-Max-Age`): the header's
/// integer-seconds value, defaulting to 5 seconds when absent
/// or unparseable and capped at 7200 seconds (2 hours), the
/// Fetch cap — a hostile or broken server must not pin a grant
/// open indefinitely.
#[must_use]
pub fn cors_preflight_cache_duration(response_headers: &[(String, String)]) -> Duration {
    const DEFAULT_MAX_AGE_SECS: u64 = 5;
    const MAX_CACHE_DURATION_SECS: u64 = 7200;
    let raw = header_value(response_headers, "access-control-max-age")
        .map(str::trim)
        .unwrap_or("");
    // Digits only (a leading `+`/`-` or decimal point is not an
    // integer-seconds value); anything else takes the default.
    // An all-digits value too large for `u64` saturates to the
    // cap below rather than the default.
    let seconds: u64 = if !raw.is_empty() && raw.bytes().all(|b| b.is_ascii_digit()) {
        raw.parse().unwrap_or(MAX_CACHE_DURATION_SECS)
    } else {
        DEFAULT_MAX_AGE_SECS
    };
    Duration::from_secs(seconds.min(MAX_CACHE_DURATION_SECS))
}

/// The actual-response CORS verdict for a cross-origin response
/// to a CORS-mode (or preflighted) request (Fetch §3.2.5 CORS
/// check): the response must authorise the request's origin
/// before script may read it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CorsActualResponseVerdict {
    /// The response authorises the origin.
    Allowed,
    /// Refused, with the reason the response did not authorise.
    Refused(String),
}

/// Check an actual (post-preflight, or simple CORS-mode)
/// response against the request's `origin` (Fetch §3.2.5):
/// `Access-Control-Allow-Origin` must be the exact origin or
/// `*` (with credentials, `*` is refused); a credentialed
/// request additionally requires
/// `Access-Control-Allow-Credentials: true`.
#[must_use]
pub fn check_cors_actual_response(
    response_headers: &[(String, String)],
    origin: &str,
    credentials: bool,
) -> CorsActualResponseVerdict {
    let Some(acao) = header_value(response_headers, "access-control-allow-origin") else {
        return CorsActualResponseVerdict::Refused(
            "missing Access-Control-Allow-Origin on actual response".to_string(),
        );
    };
    if !cors_origin_allowed(acao, origin, credentials) {
        return CorsActualResponseVerdict::Refused(format!(
            "Access-Control-Allow-Origin {acao:?} does not authorise origin {origin:?}"
        ));
    }
    if credentials {
        let acac = header_value(response_headers, "access-control-allow-credentials")
            .unwrap_or("")
            .trim();
        if !acac.eq_ignore_ascii_case("true") {
            return CorsActualResponseVerdict::Refused(
                "credentialed response without \
                 Access-Control-Allow-Credentials: true"
                    .to_string(),
            );
        }
    }
    CorsActualResponseVerdict::Allowed
}

// ---------------------------------------------------------------------------
// Content Security Policy (CSP Level 3)
// ---------------------------------------------------------------------------

/// One parsed CSP source expression. The subset is the
/// enforcement-relevant grammar: `'self'`, `'unsafe-inline'`,
/// `'unsafe-eval'`, `'none'`, `'strict-dynamic'`, scheme sources
/// (`https:`, `data:`), host sources (`example.com`,
/// `*.example.com`, `example.com:8443`), `*`, hashes
/// (`'sha256-…'`) and nonces (`'nonce-…'`). Anything else is kept
/// as [`CspSourceExpression::Raw`] so an unrecognised token in a
/// policy is visible in inspection but never matches a fetch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CspSourceExpression {
    /// `'self'` — the document's own origin.
    Self_,
    /// `'unsafe-inline'` — inline script/style content allowed.
    UnsafeInline,
    /// `'unsafe-eval'` — `eval()`/code generation allowed.
    UnsafeEval,
    /// `'none'` — nothing allowed for this directive.
    None,
    /// `'strict-dynamic'` — trust propagates through dynamically
    /// loaded scripts (only meaningful with script directives).
    StrictDynamic,
    /// `*` — any scheme/host (http/https only for fetches).
    Wildcard,
    /// A scheme source such as `https:` or `data:`.
    Scheme(String),
    /// A host source: `(wildcard_subdomain, host, port)`.
    /// `port: None` means any port (the scheme default rule of
    /// CSP host-source matching: a host source without a port
    /// matches the scheme's default port only when the policy's
    /// scheme is http/https — see [`host_source_matches`]).
    Host {
        /// True for `*.example.com`.
        wildcard_subdomain: bool,
        /// The host literal (lowercased, bracket-stripped).
        host: String,
        /// Explicit port, when written.
        port: Option<u16>,
        /// Explicit scheme, when written (`https://example.com`).
        scheme: Option<String>,
        /// Explicit path prefix, when written (`example.com/lib/`).
        /// A trailing-slash path matches any sub-match under it;
        /// no path matches every path. Kept verbatim (case-sensitive).
        path: Option<String>,
    },
    /// `'sha256-…'`: the base64-encoded digest of allowed
    /// inline content (`algorithm` is `"sha256"`/`"sha384"`/
    /// `"sha512"`; Spiral hashes with sha256 — sha384/512
    /// expressions parse and are reported, and never match
    /// Spiral's sha256 digests, which fails closed).
    Hash {
        /// Algorithm token (`sha256`/`sha384`/`sha512`).
        algorithm: String,
        /// Base64 digest text as written.
        digest_b64: String,
    },
    /// `'nonce-…'`: the per-response nonce value.
    Nonce(String),
    /// Any other token, kept verbatim (never matches).
    Raw(String),
}

/// One CSP directive: a name and its source list, in written
/// order. Duplicate directives in one policy: the first wins
/// (CSP Level 3 §4 — later duplicates are ignored), which
/// [`CspPolicy::parse`] enforces.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CspDirective {
    /// Directive name, lowercased (`script-src`, `default-src`, …).
    pub name: String,
    /// Source expressions, in written order.
    pub sources: Vec<CspSourceExpression>,
}

/// A parsed `Content-Security-Policy` header value.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CspPolicy {
    directives: Vec<CspDirective>,
}

impl CspPolicy {
    /// Parse a header value: semicolon-separated directives,
    /// whitespace-separated source expressions.
    #[must_use]
    pub fn parse(value: &str) -> Self {
        let mut directives: Vec<CspDirective> = Vec::new();
        for part in value.split(';') {
            let part = part.trim();
            if part.is_empty() {
                continue;
            }
            let mut tokens = part.split_whitespace();
            let Some(name) = tokens.next() else {
                continue;
            };
            let name = name.to_ascii_lowercase();
            if directives.iter().any(|d: &CspDirective| d.name == name) {
                // First directive wins (CSP §4).
                continue;
            }
            let sources: Vec<CspSourceExpression> = tokens.map(parse_source_expression).collect();
            directives.push(CspDirective { name, sources });
        }
        Self { directives }
    }

    /// All directives, in written order.
    #[must_use]
    pub fn directives(&self) -> &[CspDirective] {
        &self.directives
    }

    /// The directive named `name`, if present.
    #[must_use]
    pub fn directive(&self, name: &str) -> Option<&CspDirective> {
        self.directives.iter().find(|d| d.name == name)
    }

    /// The effective source list for a fetch kind: the named
    /// directive when present (`script-src-elem`, then
    /// `script-src`, then `default-src` per the CSP fallback
    /// chains), otherwise the chain's next entry; `None` when
    /// no directive in the chain exists (no restriction).
    #[must_use]
    pub fn effective_sources(&self, chain: &[&str]) -> Option<&[CspSourceExpression]> {
        for name in chain {
            if let Some(d) = self.directive(name) {
                return Some(&d.sources);
            }
        }
        None
    }
}

/// Parse one source-expression token into
/// [`CspSourceExpression`]. Keywords are case-insensitive;
/// everything unrecognised is kept as [`CspSourceExpression::Raw`].
fn parse_source_expression(token: &str) -> CspSourceExpression {
    let lower = token.to_ascii_lowercase();
    match lower.as_str() {
        "'self'" => return CspSourceExpression::Self_,
        "'unsafe-inline'" => return CspSourceExpression::UnsafeInline,
        "'unsafe-eval'" => return CspSourceExpression::UnsafeEval,
        "'none'" => return CspSourceExpression::None,
        "'strict-dynamic'" => return CspSourceExpression::StrictDynamic,
        "'unsafe-hashes'" => return CspSourceExpression::Raw(token.to_string()),
        "*" => return CspSourceExpression::Wildcard,
        _ => {}
    }
    if lower.starts_with("'nonce-") && lower.ends_with('\'') {
        return CspSourceExpression::Nonce(token[7..token.len() - 1].to_string());
    }
    for algorithm in ["sha256", "sha384", "sha512"] {
        let prefix = format!("'{algorithm}-");
        if lower.starts_with(&prefix) && lower.ends_with('\'') {
            let inner = &token[prefix.len()..token.len() - 1];
            return CspSourceExpression::Hash {
                algorithm: algorithm.to_string(),
                digest_b64: inner.to_string(),
            };
        }
    }
    // Scheme source: token ending in ':' with no '/', e.g. `https:`.
    if lower.ends_with(':') && !lower.contains('/') && !lower.contains('.') {
        let scheme = lower.trim_end_matches(':').to_string();
        if !scheme.is_empty()
            && scheme
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
        {
            return CspSourceExpression::Scheme(scheme);
        }
    }
    // Host source, optionally with scheme and/or path:
    // `[scheme://]host[:port][/path]` / `*.host[:port][/path]`.
    parse_host_source(token)
}

fn parse_host_source(token: &str) -> CspSourceExpression {
    let (scheme, rest) = match token.split_once("://") {
        Some((s, rest)) => (Some(s.to_ascii_lowercase()), rest),
        None => (None, token),
    };
    let (hostport, path) = match rest.find('/') {
        Some(index) => (&rest[..index], Some(rest[index..].to_string())),
        None => (rest, None),
    };
    let (hostport, port) = match hostport.rfind(':') {
        Some(index) => {
            let port_text = &hostport[index + 1..];
            match port_text.parse::<u16>() {
                Ok(port) => (&hostport[..index], Some(port)),
                Err(_) => (hostport, None),
            }
        }
        None => (hostport, None),
    };
    if hostport.is_empty() {
        return CspSourceExpression::Raw(token.to_string());
    }
    // Normalise through `normalise_host` so an IPv6 literal
    // host source (`[::1]`, optionally `[::1]:8443`) compares
    // equal to the bracket-stripped request host (`::1`):
    // keeping the brackets would make the source unmatchable.
    let (wildcard_subdomain, host) = match hostport.strip_prefix("*.") {
        Some(stripped) => (true, normalise_host(stripped)),
        None => (false, normalise_host(hostport)),
    };
    if host.is_empty() || host.contains(char::is_whitespace) {
        return CspSourceExpression::Raw(token.to_string());
    }
    CspSourceExpression::Host {
        wildcard_subdomain,
        host,
        port,
        scheme,
        path,
    }
}

/// The fetch-kind chains of CSP Level 3 §6.2 / directive
/// fallback rules, keyed by the caller-facing kind name.
pub fn fallback_chain(kind: CspFetchKind) -> &'static [&'static str] {
    match kind {
        CspFetchKind::ScriptElem => &["script-src-elem", "script-src", "default-src"],
        CspFetchKind::ScriptAttr => &["script-src-attr", "script-src", "default-src"],
        CspFetchKind::StyleElem => &["style-src-elem", "style-src", "default-src"],
        CspFetchKind::StyleAttr => &["style-src-attr", "style-src", "default-src"],
        CspFetchKind::Child => &["child-src", "default-src"],
        CspFetchKind::Worker => &["worker-src", "child-src", "script-src", "default-src"],
        CspFetchKind::Img => &["img-src", "default-src"],
        CspFetchKind::Font => &["font-src", "default-src"],
        CspFetchKind::Connect => &["connect-src", "default-src"],
        CspFetchKind::Media => &["media-src", "default-src"],
        CspFetchKind::Object => &["object-src", "default-src"],
        CspFetchKind::Manifest => &["manifest-src", "default-src"],
        CspFetchKind::Frame => &["frame-src", "child-src", "default-src"],
        // `form-action` does not fall back to `default-src`
        // (absent directive ⇒ unrestricted, matching
        // `csp_allows_form_action`).
        CspFetchKind::Form => &["form-action"],
    }
}

/// The fetch kinds a CSP decision is asked about. Mirrors the
/// CSP destination set; `Preload`/`Prefetch`/`Ping` share
/// `default-src` and are not modelled separately.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CspFetchKind {
    /// `<script src>` and inline `<script>` blocks
    /// (`script-src-elem` chain).
    ScriptElem,
    /// Event-handler attributes and inline event content
    /// (`script-src-attr` chain).
    ScriptAttr,
    /// `<style>`/stylesheets (`style-src-elem` chain).
    StyleElem,
    /// `style=` attributes (`style-src-attr` chain).
    StyleAttr,
    /// `<object>`/`<embed>`/`<iframe>` fallback chain.
    Child,
    /// Web workers (`worker-src` chain).
    Worker,
    /// Images.
    Img,
    /// Fonts.
    Font,
    /// `fetch()`/XHR/WebSocket connects.
    Connect,
    /// `<video>`/`<audio>`/`<track>`.
    Media,
    /// `<object>`/`<embed>` (plugin content).
    Object,
    /// Web app manifests.
    Manifest,
    /// `<iframe>`/frameset navigation targets.
    Frame,
    /// Form submissions (`form-action` chain; M3-27 review
    /// round 1: a POST submission is a subresource connect
    /// judged by `form-action`, not `script-src`).
    Form,
}

/// The CSP verdict for one fetch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CspVerdict {
    /// Allowed by the policy (or unrestricted).
    Allowed,
    /// Blocked: `directive` is the effective directive whose
    /// source list refused (for violation reporting).
    Blocked {
        /// The directive that refused (`script-src`, …).
        directive: String,
    },
}

impl CspVerdict {
    /// True when the fetch is allowed.
    #[must_use]
    pub fn is_allowed(&self) -> bool {
        matches!(self, Self::Allowed)
    }
}

/// Decide whether `request` may be fetched from `document`
/// under `policy` for `kind`. The default document URL for
/// `'self'` matching is `document`; relative resolution is the
/// caller's job (pass the already-resolved request URL).
#[must_use]
pub fn csp_allows_url(
    policy: &CspPolicy,
    kind: CspFetchKind,
    document: &Url,
    request: &Url,
) -> CspVerdict {
    let Some(effective) = policy.effective_sources(fallback_chain(kind)) else {
        return CspVerdict::Allowed;
    };
    let directive_name = fallback_chain(kind)
        .iter()
        .find(|name| policy.directive(name).is_some())
        .copied()
        .unwrap_or("default-src")
        .to_string();
    if source_list_allows_url(effective, document, request) {
        CspVerdict::Allowed
    } else {
        CspVerdict::Blocked {
            directive: directive_name,
        }
    }
}

/// Whether any source in `list` allows `request` (from
/// `document`). `'none'` short-circuits the list to deny —
/// even alongside other expressions, per CSP §4.2 (`'none'`
/// with other sources is ignored *by the spec* when other
/// sources are present… except that a lone `'none'` denies
/// everything; the spec's actual rule: if the source list
/// contains `'none'` and any other expression, `'none'` is
/// dropped. Modelled faithfully below).
fn source_list_allows_url(list: &[CspSourceExpression], document: &Url, request: &Url) -> bool {
    let has_none = list.iter().any(|s| matches!(s, CspSourceExpression::None));
    let has_other = list.iter().any(|s| !matches!(s, CspSourceExpression::None));
    if has_none && !has_other {
        return false;
    }
    list.iter()
        .any(|expr| source_allows_url(expr, document, request))
}

fn source_allows_url(expr: &CspSourceExpression, document: &Url, request: &Url) -> bool {
    match expr {
        CspSourceExpression::Self_ => is_same_origin(document, request),
        CspSourceExpression::Wildcard => {
            matches!(request.scheme(), "http" | "https" | "ws" | "wss")
        }
        CspSourceExpression::Scheme(scheme) => request.scheme() == scheme.as_str(),
        CspSourceExpression::Host {
            wildcard_subdomain,
            host,
            port,
            scheme,
            path,
        } => host_source_matches(
            *wildcard_subdomain,
            host,
            *port,
            scheme.as_deref(),
            path.as_deref(),
            document,
            request,
        ),
        // Keywords that do not describe fetches: `'unsafe-inline'`
        // etc. never authorise a URL fetch on their own.
        CspSourceExpression::UnsafeInline
        | CspSourceExpression::UnsafeEval
        | CspSourceExpression::StrictDynamic
        | CspSourceExpression::None
        | CspSourceExpression::Hash { .. }
        | CspSourceExpression::Nonce(_)
        | CspSourceExpression::Raw(_) => false,
    }
}

fn host_source_matches(
    wildcard_subdomain: bool,
    host: &str,
    port: Option<u16>,
    scheme: Option<&str>,
    path: Option<&str>,
    document: &Url,
    request: &Url,
) -> bool {
    // Scheme: explicit scheme must match; a scheme-less host
    // source matches the document's scheme (CSP §6.7.2.3: a
    // host source without a scheme matches the document's
    // scheme, with http↔https upgrade allowed for https
    // documents — an https document's `example.com` matches an
    // https fetch, and the spec's "scheme-part matching" treats
    // ws/wss/http/https as one family here).
    if let Some(expected) = scheme {
        if request.scheme() != expected {
            return false;
        }
    } else if !scheme_family_matches(document.scheme(), request.scheme()) {
        return false;
    }
    let Some(request_host) = request.host_str() else {
        return false;
    };
    let request_host = normalise_host(&request_host);
    let host_matches = if wildcard_subdomain {
        request_host.ends_with(&format!(".{host}")) && !is_ip_host(&request_host)
    } else {
        request_host == host
    };
    if !host_matches {
        return false;
    }
    if let Some(expected_port) = port {
        let request_port = request.port_or_known_default();
        if request_port != Some(expected_port) {
            return false;
        }
    }
    if let Some(prefix) = path {
        let request_path = request.path();
        if prefix.ends_with('/') {
            if !request_path.starts_with(prefix) {
                return false;
            }
        } else if request_path != prefix {
            return false;
        }
    }
    true
}

/// Scheme-part matching for scheme-less host sources: http and
/// https are one family (an https document may match an http
/// host source, per the spec's upgrade rule), ws/wss likewise.
fn scheme_family_matches(document_scheme: &str, request_scheme: &str) -> bool {
    fn family(scheme: &str) -> u8 {
        match scheme {
            "http" | "https" => 1,
            "ws" | "wss" => 2,
            _ => 3,
        }
    }
    family(document_scheme) == family(request_scheme)
}

/// Decide an inline script/style block under `policy` for
/// `kind` (`ScriptElem`/`StyleElem`): allowed when the
/// effective directive carries `'unsafe-inline'`, a matching
/// `'nonce-…'`, or a matching `'sha256-…'` hash over the exact
/// inline bytes (CSP hashes are computed over the script/style
/// text as written, with no normalisation). Hash/nonce
/// interaction (the M2-11 task's named concern): when a nonce
/// or hash source is present, `'unsafe-inline'` is *ignored*
/// for that execution context (CSP Level 3 §6.8.2.2.3 — the
/// presence of a nonce/hash suppresses the unsafe-inline
/// fallback). Modelled here: if the list contains any
/// `Hash`/`Nonce` source for this directive, only those
/// authorise; `'unsafe-inline'` is consulted only when none
/// are present. Pillar-3 policy transforms (the engine
/// filtering layer that may rewrite a page before execution)
/// must therefore treat a page's nonce/hash sources as the
/// authority on inline content and never inject an
/// `'unsafe-inline'`-equivalent bypass.
#[must_use]
pub fn csp_allows_inline(
    policy: &CspPolicy,
    kind: CspFetchKind,
    content: &[u8],
    nonce: Option<&str>,
) -> CspVerdict {
    let Some(effective) = policy.effective_sources(fallback_chain(kind)) else {
        return CspVerdict::Allowed;
    };
    let directive_name = fallback_chain(kind)
        .iter()
        .find(|name| policy.directive(name).is_some())
        .copied()
        .unwrap_or("default-src")
        .to_string();
    let has_hash_or_nonce = effective.iter().any(|s| {
        matches!(
            s,
            CspSourceExpression::Hash { .. } | CspSourceExpression::Nonce(_)
        )
    });
    let allowed = if has_hash_or_nonce {
        // Nonce first (cheap), then hash.
        let nonce_ok = nonce.is_some_and(|n| {
            effective.iter().any(|s| match s {
                CspSourceExpression::Nonce(expected) => {
                    constant_time_eq(expected.as_bytes(), n.as_bytes())
                }
                _ => false,
            })
        });
        nonce_ok || hash_matches(effective, content)
    } else {
        effective
            .iter()
            .any(|s| matches!(s, CspSourceExpression::UnsafeInline))
    };
    if allowed {
        CspVerdict::Allowed
    } else {
        CspVerdict::Blocked {
            directive: directive_name,
        }
    }
}

/// Whether any `'sha256-…'` hash source in `list` matches
/// `content` (sha384/sha512 expressions are reported in
/// inspection but never match Spiral's sha256 digests — the
/// documented fail-closed reading).
fn hash_matches(list: &[CspSourceExpression], content: &[u8]) -> bool {
    let digest = Crypto::new().sha256(content);
    list.iter().any(|expr| match expr {
        CspSourceExpression::Hash {
            algorithm,
            digest_b64,
        } if algorithm == "sha256" => {
            let Some(expected) = base64_decode(digest_b64) else {
                return false;
            };
            constant_time_eq(&expected, &digest)
        }
        _ => false,
    })
}

/// `'unsafe-eval'` authorisation for `eval()`/code generation:
/// granted iff the effective script directive carries it.
/// (`'strict-dynamic'` does not imply eval.)
///
/// The fallback chain here is deliberately *not* the
/// `script-src-elem` chain: CSP Level 3 §6.1.10 makes
/// `'unsafe-eval'` a global page flag, and `script-src-elem` /
/// `script-src-attr` are not consulted for this check — only
/// `script-src` (or its `default-src` fallback) decides. A
/// policy of `script-src 'self'; script-src-elem 'unsafe-eval'`
/// therefore still blocks `eval()`.
#[must_use]
pub fn csp_allows_eval(policy: &CspPolicy) -> bool {
    let Some(effective) = policy.effective_sources(&["script-src", "default-src"]) else {
        return true;
    };
    effective
        .iter()
        .any(|s| matches!(s, CspSourceExpression::UnsafeEval))
}

/// Serialise a policy back to header form (inspection and
/// round-trip tests). Directive order and source order are
/// preserved as parsed.
impl CspPolicy {
    /// The header serialisation.
    #[must_use]
    pub fn serialise(&self) -> String {
        self.directives
            .iter()
            .map(|d| {
                let mut out = d.name.clone();
                for source in &d.sources {
                    out.push(' ');
                    out.push_str(&source_expression_text(source));
                }
                out
            })
            .collect::<Vec<_>>()
            .join("; ")
    }
}

fn source_expression_text(expr: &CspSourceExpression) -> String {
    match expr {
        CspSourceExpression::Self_ => "'self'".to_string(),
        CspSourceExpression::UnsafeInline => "'unsafe-inline'".to_string(),
        CspSourceExpression::UnsafeEval => "'unsafe-eval'".to_string(),
        CspSourceExpression::None => "'none'".to_string(),
        CspSourceExpression::StrictDynamic => "'strict-dynamic'".to_string(),
        CspSourceExpression::Wildcard => "*".to_string(),
        CspSourceExpression::Scheme(scheme) => format!("{scheme}:"),
        CspSourceExpression::Host {
            wildcard_subdomain,
            host,
            port,
            scheme,
            path,
        } => {
            let mut out = String::new();
            if let Some(scheme) = scheme {
                out.push_str(scheme);
                out.push_str("://");
            }
            if *wildcard_subdomain {
                out.push_str("*.");
            }
            // IPv6 literals serialise bracketed (the stored
            // form is bracket-stripped for matching).
            if host.contains(':') {
                out.push('[');
                out.push_str(host);
                out.push(']');
            } else {
                out.push_str(host);
            }
            if let Some(port) = port {
                out.push(':');
                out.push_str(&port.to_string());
            }
            if let Some(path) = path {
                out.push_str(path);
            }
            out
        }
        CspSourceExpression::Hash {
            algorithm,
            digest_b64,
        } => format!("'{algorithm}-{digest_b64}'"),
        CspSourceExpression::Nonce(nonce) => format!("'nonce-{nonce}'"),
        CspSourceExpression::Raw(raw) => raw.clone(),
    }
}

// ---------------------------------------------------------------------------
// Subresource Integrity (SRI) — the CSP hash family's sibling
// ---------------------------------------------------------------------------

/// Verify `content` against an `integrity` attribute value
/// (`sha256-…` tokens, optionally multiple). Spiral verifies
/// sha256 tokens (the algorithm `spiral-crypto` ships); a
/// value with no verifiable token fails closed.
#[must_use]
pub fn sri_matches(integrity: &str, content: &[u8]) -> bool {
    let digest = Crypto::new().sha256(content);
    for token in integrity.split_whitespace() {
        let Some((algorithm, rest)) = token.split_once('-') else {
            continue;
        };
        if algorithm != "sha256" {
            continue;
        }
        let b64 = rest.split('?').next().unwrap_or("");
        let Some(expected) = base64_decode(b64) else {
            continue;
        };
        if constant_time_eq(&expected, &digest) {
            return true;
        }
    }
    false
}

// ---------------------------------------------------------------------------
// Frame ancestors / X-Frame-Options / form-action / base-uri (CSP §6.7)
// ---------------------------------------------------------------------------

/// Whether `ancestor` (the embedding document) may frame
/// `document` under `policy`: the `frame-ancestors` directive
/// when present, else unrestricted. (X-Frame-Options is the
/// header spelling the fetch layer consults separately via
/// [`x_frame_options_allows`] so either header form blocks a
/// framing it forbids.)
#[must_use]
pub fn csp_allows_frame_ancestor(policy: &CspPolicy, document: &Url, ancestor: &Url) -> bool {
    let Some(directive) = policy.directive("frame-ancestors") else {
        return true;
    };
    source_list_allows_url(&directive.sources, document, ancestor)
}

/// Whether `ancestor` may frame `document` under an
/// `X-Frame-Options` header value (`DENY` / `SAMEORIGIN` /
/// `ALLOW-FROM <origin>` — the obsolete ALLOW-FROM is parsed
/// and treated as ignored, per modern spec behaviour: unknown
/// values allow the frame). Absent header allows.
#[must_use]
pub fn x_frame_options_allows(value: Option<&str>, same_origin: bool) -> bool {
    let Some(value) = value else {
        return true;
    };
    match value.trim().to_ascii_uppercase().as_str() {
        "DENY" => false,
        "SAMEORIGIN" => same_origin,
        _ => true,
    }
}

/// Whether a form submission from `document` to `action` is
/// allowed (`form-action` directive; absent ⇒ unrestricted).
#[must_use]
pub fn csp_allows_form_action(policy: &CspPolicy, document: &Url, action: &Url) -> bool {
    let Some(directive) = policy.directive("form-action") else {
        return true;
    };
    source_list_allows_url(&directive.sources, document, action)
}

/// Whether `base` is an allowed `<base href>` target from
/// `document` (`base-uri` directive; absent ⇒ unrestricted).
/// `'self'` semantics use the document as authority.
#[must_use]
pub fn csp_allows_base_uri(policy: &CspPolicy, document: &Url, base: &Url) -> bool {
    let Some(directive) = policy.directive("base-uri") else {
        return true;
    };
    source_list_allows_url(&directive.sources, document, base)
}

// ---------------------------------------------------------------------------
// Response-header bundle — the one consult point for a document fetch
// ---------------------------------------------------------------------------

/// The security-relevant headers of one document response,
/// collected once (the fetch layer hands them in). Multiple
/// `Content-Security-Policy` headers are **each** an
/// independent policy that must all pass (CSP §4: every header
/// is enforced; the intersection decides).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResponseSecurityHeaders {
    /// Every `Content-Security-Policy` value, in wire order.
    pub content_security_policies: Vec<String>,
    /// `Strict-Transport-Security`, when present.
    pub strict_transport_security: Option<String>,
    /// `Referrer-Policy`, when present (last value wins when
    /// several are sent — the map shape collapses duplicates;
    /// this field holds the surviving value).
    pub referrer_policy: Option<String>,
    /// `Permissions-Policy`, when present.
    pub permissions_policy: Option<String>,
    /// `Cross-Origin-Opener-Policy`, when present.
    pub coop: Option<String>,
    /// `Cross-Origin-Embedder-Policy`, when present.
    pub coep: Option<String>,
    /// `X-Frame-Options`, when present.
    pub x_frame_options: Option<String>,
}

impl ResponseSecurityHeaders {
    /// Collect from a `(name, value)` header list (the shape
    /// the network layer's `headers_to_map` collapses — this
    /// collector takes the raw list so multiple CSP headers
    /// survive; header names are matched case-insensitively).
    #[must_use]
    pub fn collect(headers: &[(String, String)]) -> Self {
        let mut out = Self::default();
        for (name, value) in headers {
            match normalise_header_name(name).as_str() {
                "content-security-policy" => out.content_security_policies.push(value.clone()),
                "strict-transport-security" => out.strict_transport_security = Some(value.clone()),
                "referrer-policy" => out.referrer_policy = Some(value.clone()),
                "permissions-policy" => out.permissions_policy = Some(value.clone()),
                "cross-origin-opener-policy" => out.coop = Some(value.clone()),
                "cross-origin-embedder-policy" => out.coep = Some(value.clone()),
                "x-frame-options" => out.x_frame_options = Some(value.clone()),
                _ => {}
            }
        }
        out
    }

    /// The parsed CSP policies, one per header value.
    #[must_use]
    pub fn csp_policies(&self) -> Vec<CspPolicy> {
        self.content_security_policies
            .iter()
            .map(|v| CspPolicy::parse(v))
            .collect()
    }

    /// Whether `request` (a subresource fetch from `document`)
    /// is allowed by **every** CSP policy on the document —
    /// the intersection rule. The first refusing directive
    /// name is returned in the verdict for reporting.
    #[must_use]
    pub fn csp_allows(&self, kind: CspFetchKind, document: &Url, request: &Url) -> CspVerdict {
        for policy in self.csp_policies() {
            let verdict = csp_allows_url(&policy, kind, document, request);
            if !verdict.is_allowed() {
                return verdict;
            }
        }
        CspVerdict::Allowed
    }

    /// Whether an inline block is allowed by every policy.
    #[must_use]
    pub fn csp_allows_inline(
        &self,
        kind: CspFetchKind,
        content: &[u8],
        nonce: Option<&str>,
    ) -> CspVerdict {
        for policy in self.csp_policies() {
            let verdict = csp_allows_inline(&policy, kind, content, nonce);
            if !verdict.is_allowed() {
                return verdict;
            }
        }
        CspVerdict::Allowed
    }

    /// The document's referrer policy resolved from its
    /// headers (spec default when absent).
    #[must_use]
    pub fn referrer_policy(&self) -> ReferrerPolicy {
        referrer_policy_from_header(self.referrer_policy.as_deref())
    }

    /// The document's permissions policy (empty when absent).
    #[must_use]
    pub fn permissions_policy(&self) -> PermissionsPolicy {
        PermissionsPolicy::parse(self.permissions_policy.as_deref().unwrap_or(""))
    }

    /// The document's COOP value (unsafe-none when absent).
    #[must_use]
    pub fn coop(&self) -> CoopValue {
        CoopValue::parse(self.coop.as_deref().unwrap_or(""))
    }

    /// The document's cross-origin isolation verdict.
    #[must_use]
    pub fn cross_origin_isolation(&self) -> CrossOriginIsolation {
        cross_origin_isolation(self.coop(), self.coep.as_deref().unwrap_or(""))
    }

    /// Whether `ancestor` may frame the document carrying
    /// these headers: both CSP `frame-ancestors` (every policy)
    /// and `X-Frame-Options` must permit.
    #[must_use]
    pub fn framing_allowed(&self, document: &Url, ancestor: &Url) -> bool {
        let same_origin = is_same_origin(document, ancestor);
        if !x_frame_options_allows(self.x_frame_options.as_deref(), same_origin) {
            return false;
        }
        self.csp_policies()
            .iter()
            .all(|p| csp_allows_frame_ancestor(p, document, ancestor))
    }
}

/// Keep the helper reachable-by-consumer discipline honest:
/// the bundle collector is exercised by the integration tests
/// against real loopback responses; this in-module test pins
/// the duplicate-CSP intersection locally as well.
#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn url(text: &str) -> Url {
        Url::parse(text).expect("test url parses")
    }

    // -- SOP ---------------------------------------------------------

    #[test]
    fn same_origin_requires_scheme_host_port() {
        let a = url("https://example.com/a");
        assert!(is_same_origin(&a, &url("https://example.com/b")));
        assert!(!is_same_origin(&a, &url("http://example.com/a")));
        assert!(!is_same_origin(&a, &url("https://sub.example.com/a")));
        assert!(!is_same_origin(&a, &url("https://example.com:8443/a")));
    }

    #[test]
    fn same_origin_default_port_is_elided() {
        assert!(is_same_origin(
            &url("http://example.com:80/a"),
            &url("http://example.com/b")
        ));
        assert!(is_same_origin(
            &url("https://example.com:443/a"),
            &url("https://example.com/b")
        ));
    }

    #[test]
    fn opaque_origins_never_match() {
        assert!(!is_same_origin(&url("data:,x"), &url("data:,x")));
        assert!(!is_same_origin(&url("about:blank"), &url("about:blank")));
        assert!(!is_same_origin(
            &url("data:,x"),
            &url("https://example.com/")
        ));
    }

    #[test]
    fn same_site_scheme_class_and_host_rules() {
        assert!(is_same_site(
            &url("https://a.example.com/"),
            &url("https://example.com/")
        ));
        assert!(is_same_site(
            &url("https://example.com/"),
            &url("https://b.example.com/")
        ));
        assert!(!is_same_site(
            &url("https://example.com/"),
            &url("http://example.com/")
        ));
        assert!(!is_same_site(
            &url("https://other.org/"),
            &url("https://example.com/")
        ));
        // Ports do not affect site.
        assert!(is_same_site(
            &url("https://example.com:8443/"),
            &url("https://example.com/")
        ));
        // IP literals: equality only.
        assert!(!is_same_site(
            &url("http://127.0.0.1/"),
            &url("http://127.0.0.2/")
        ));
        assert!(is_same_site(
            &url("http://127.0.0.1:8080/"),
            &url("http://127.0.0.1/")
        ));
        // M3-07 PSL cases: private-section public suffixes make
        // each sub-domain its own site (the old suffix
        // approximation called these same-site).
        assert!(!is_same_site(
            &url("https://a.github.io/"),
            &url("https://b.github.io/")
        ));
        assert!(is_same_site(
            &url("https://a.github.io/"),
            &url("https://www.a.github.io/")
        ));
        assert!(is_same_site(
            &url("https://x.example.co.uk/"),
            &url("https://y.example.co.uk/")
        ));
    }

    #[test]
    fn mixed_content_blocks_only_secure_contexts() {
        let doc = url("https://example.com/page");
        assert_eq!(
            mixed_content_decision(&doc, &url("https://cdn.example/a.js")),
            MixedContentDecision::Allowed
        );
        assert_eq!(
            mixed_content_decision(&doc, &url("http://cdn.example/a.js")),
            MixedContentDecision::Blocked
        );
        assert_eq!(
            mixed_content_decision(&doc, &url("ws://cdn.example/sock")),
            MixedContentDecision::Blocked
        );
        assert_eq!(
            mixed_content_decision(&doc, &url("wss://cdn.example/sock")),
            MixedContentDecision::Allowed
        );
        // Plain-http document: no surface.
        let plain = url("http://example.com/page");
        assert_eq!(
            mixed_content_decision(&plain, &url("http://cdn.example/a.js")),
            MixedContentDecision::Allowed
        );
        // data: inherits the document context.
        assert_eq!(
            mixed_content_decision(&doc, &url("data:,x")),
            MixedContentDecision::Allowed
        );
    }

    // -- HSTS --------------------------------------------------------

    #[test]
    fn hsts_parses_max_age_and_directives() {
        let p = parse_hsts("max-age=63072000; includeSubDomains; preload").expect("parses");
        assert_eq!(p.max_age, Duration::from_secs(63_072_000));
        assert!(p.include_subdomains);
        assert!(p.preload);
        // Case-insensitive, quoted value.
        let p = parse_hsts("MAX-AGE=\"100\"").expect("parses");
        assert_eq!(p.max_age, Duration::from_secs(100));
        assert!(!p.include_subdomains);
    }

    #[test]
    fn hsts_rejects_malformed_max_age() {
        assert!(parse_hsts("includeSubDomains").is_none());
        assert!(parse_hsts("max-age=").is_none());
        assert!(parse_hsts("max-age=-1").is_none());
        assert!(parse_hsts("max-age=12.5").is_none());
        assert!(parse_hsts("max-age=100; max-age=200").is_none());
        assert!(parse_hsts("max-age=abc").is_none());
    }

    #[test]
    fn hsts_store_expiry_include_subdomains_and_delete() {
        let mut store = HstsStore::new();
        store.store(
            "example.com",
            parse_hsts("max-age=100; includeSubDomains").unwrap(),
            Duration::ZERO,
        );
        assert!(store.should_upgrade("example.com", Duration::from_secs(50)));
        assert!(store.should_upgrade("sub.example.com", Duration::from_secs(50)));
        assert!(!store.should_upgrade("sub.example.com", Duration::from_secs(150)));
        assert!(!store.should_upgrade("other.org", Duration::from_secs(50)));
        // max-age=0 deletes the exact entry.
        store.store(
            "example.com",
            parse_hsts("max-age=0").unwrap(),
            Duration::from_secs(10),
        );
        assert!(!store.should_upgrade("example.com", Duration::from_secs(11)));
        assert!(!store.should_upgrade("sub.example.com", Duration::from_secs(11)));
        assert!(store.is_empty());
    }

    #[test]
    fn hsts_expired_exact_entry_falls_through_to_ancestor() {
        // Regression: an expired exact-host policy is ignored
        // (RFC 6797), so a live ancestor includeSubDomains
        // policy still covers the host. The expired entry is
        // never pruned here, so consult must not depend on
        // pruning.
        let mut store = HstsStore::new();
        store.store(
            "sub.example.com",
            parse_hsts("max-age=1").unwrap(),
            Duration::ZERO,
        );
        store.store(
            "example.com",
            parse_hsts("max-age=63072000; includeSubDomains").unwrap(),
            Duration::ZERO,
        );
        // Before the short policy expires it covers the host.
        assert!(store.should_upgrade("sub.example.com", Duration::from_millis(500)));
        // After it expires the ancestor policy takes over.
        assert!(store.should_upgrade("sub.example.com", Duration::from_secs(2)));
        // Expired exact entry with no live ancestor: no upgrade.
        let mut bare = HstsStore::new();
        bare.store(
            "sub.example.com",
            parse_hsts("max-age=1").unwrap(),
            Duration::ZERO,
        );
        assert!(!bare.should_upgrade("sub.example.com", Duration::from_secs(2)));
        // Expired ancestor likewise does not cover.
        let mut expired_ancestor = HstsStore::new();
        expired_ancestor.store(
            "example.com",
            parse_hsts("max-age=1; includeSubDomains").unwrap(),
            Duration::ZERO,
        );
        expired_ancestor.store(
            "sub.example.com",
            parse_hsts("max-age=1").unwrap(),
            Duration::ZERO,
        );
        assert!(!expired_ancestor.should_upgrade("sub.example.com", Duration::from_secs(2)));
    }

    #[test]
    fn hsts_store_without_include_subdomains_does_not_cover_subs() {
        let mut store = HstsStore::new();
        store.store(
            "example.com",
            parse_hsts("max-age=100").unwrap(),
            Duration::ZERO,
        );
        assert!(store.should_upgrade("example.com", Duration::from_secs(1)));
        assert!(!store.should_upgrade("sub.example.com", Duration::from_secs(1)));
        // IP literals never gain sub-domain coverage.
        let mut st2 = HstsStore::new();
        st2.store(
            "127.0.0.1",
            parse_hsts("max-age=100; includeSubDomains").unwrap(),
            Duration::ZERO,
        );
        assert!(st2.should_upgrade("127.0.0.1", Duration::from_secs(1)));
        assert!(!st2.should_upgrade("other.127.0.0.1", Duration::from_secs(1)));
    }

    #[test]
    fn hsts_rewrite_upgrades_http_preserving_port() {
        let mut store = HstsStore::new();
        store.store(
            "example.com",
            parse_hsts("max-age=100").unwrap(),
            Duration::ZERO,
        );
        let http = url("http://example.com/page?q=1");
        let upgraded = hsts_rewrite(&http, &store, Duration::from_secs(1));
        assert_eq!(upgraded.to_string(), "https://example.com/page?q=1");
        assert_eq!(upgraded.port_or_known_default(), Some(443));
        // Non-default port preserved.
        let ported = url("http://example.com:8080/x");
        assert_eq!(
            hsts_rewrite(&ported, &store, Duration::from_secs(1)).to_string(),
            "https://example.com:8080/x"
        );
        // https input unchanged; unknown host unchanged.
        assert_eq!(
            hsts_rewrite(
                &url("https://example.com/x"),
                &store,
                Duration::from_secs(1)
            )
            .to_string(),
            "https://example.com/x"
        );
        let other = url("http://other.org/x");
        assert_eq!(
            hsts_rewrite(&other, &store, Duration::from_secs(1)).to_string(),
            "http://other.org/x"
        );
    }

    #[test]
    fn hsts_rewrite_upgrades_ws_to_wss() {
        // M3-07: `ws:` dials upgrade under the same stored
        // policy the https dial recorded.
        let mut store = HstsStore::new();
        store.store(
            "example.com",
            parse_hsts("max-age=100; includeSubDomains").unwrap(),
            Duration::ZERO,
        );
        let ws = url("ws://example.com/chat?room=1");
        let upgraded = hsts_rewrite(&ws, &store, Duration::from_secs(1));
        assert_eq!(upgraded.scheme(), "wss");
        assert_eq!(upgraded.to_string(), "wss://example.com/chat?room=1");
        assert_eq!(upgraded.port_or_known_default(), Some(443));
        // Sub-domain coverage applies; explicit non-default
        // port preserved.
        let sub = url("ws://api.example.com:9000/socket");
        assert_eq!(
            hsts_rewrite(&sub, &store, Duration::from_secs(1)).to_string(),
            "wss://api.example.com:9000/socket"
        );
        // wss input and unknown hosts are unchanged.
        assert_eq!(
            hsts_rewrite(
                &url("wss://example.com/chat"),
                &store,
                Duration::from_secs(1)
            )
            .to_string(),
            "wss://example.com/chat"
        );
        assert_eq!(
            hsts_rewrite(&url("ws://other.org/chat"), &store, Duration::from_secs(1)).to_string(),
            "ws://other.org/chat"
        );
    }

    #[test]
    fn hsts_snapshot_roundtrip_preserves_live_and_drops_expired() {
        // M3-22 persistence: snapshot at mono=10s/wall=1000 with
        // 90s remaining on a 100s policy established at mono 0.
        let mut store = HstsStore::new();
        store.store(
            "example.com",
            parse_hsts("max-age=100; includeSubDomains; preload").unwrap(),
            Duration::ZERO,
        );
        store.store(
            "gone.example",
            parse_hsts("max-age=5").unwrap(),
            Duration::ZERO,
        );
        let entries = store.snapshot(Duration::from_secs(10), 1000);
        assert_eq!(entries.len(), 1, "expired entry must be dropped");
        assert_eq!(entries[0].host, "example.com");
        assert_eq!(entries[0].max_age_secs, 100);
        assert_eq!(entries[0].expires_unix_secs, 1090);
        assert!(entries[0].include_subdomains && entries[0].preload);

        // Text roundtrip, then restore at wall=1050 (40s left):
        // live at restore time +40s, expired by +50s (saturating
        // reconstruction may extend toward max-age; assert the
        // conservative bound: live at +40, dead at +200).
        let text = encode_hsts_snapshot(&entries);
        let decoded = decode_hsts_snapshot(&text).expect("well-formed snapshot");
        assert_eq!(decoded, entries);
        let restored = HstsStore::restore(&decoded, Duration::ZERO, 1050);
        assert!(restored.should_upgrade("sub.example.com", Duration::from_secs(30)));
        assert!(!restored.should_upgrade("example.com", Duration::from_secs(200)));
        // Fully expired by wall clock: dropped at restore.
        let dead = HstsStore::restore(&decoded, Duration::ZERO, 2000);
        assert_eq!(dead.len(), 0);
    }

    #[test]
    fn hsts_snapshot_decode_refuses_malformed_files() {
        // Whole-file refusal: any malformed line poisons the lot.
        assert!(decode_hsts_snapshot("example.com\t100\t2000\n").is_none());
        assert!(decode_hsts_snapshot("example.com\t100\t2000\t0\textra\n").is_none());
        assert!(decode_hsts_snapshot("example.com\tNaN\t2000\t0\n").is_none());
        assert!(decode_hsts_snapshot("example.com\t100\t2000\t9\n").is_none());
        assert!(decode_hsts_snapshot("bad host\t100\t2000\t0\n").is_none());
        assert!(decode_hsts_snapshot("").is_some());
        assert_eq!(decode_hsts_snapshot("\n\n").unwrap().len(), 0);
    }

    #[test]
    fn hsts_snapshot_merge_unions_and_keeps_later_expiry() {
        // M3-22 review: two renderer processes' snapshots must
        // union without dropping either side's hosts, and a
        // host in both keeps the later expiry (with its policy).
        let entry = |host: &str, max_age_secs: u64, expires: u64, sub: bool| HstsSnapshotEntry {
            host: host.to_string(),
            max_age_secs,
            include_subdomains: sub,
            preload: false,
            expires_unix_secs: expires,
        };
        let a = vec![
            entry("a.example", 100, 1000, false),
            entry("x.example", 100, 1000, false),
        ];
        let b = vec![
            entry("b.example", 200, 2000, true),
            entry("x.example", 200, 3000, true),
        ];
        let merged = merge_hsts_snapshots(&a, &b);
        assert_eq!(merged.len(), 3);
        // Sorted by host: a, b, x.
        assert_eq!(merged[0].host, "a.example");
        assert_eq!(merged[1].host, "b.example");
        assert_eq!(merged[2].host, "x.example");
        assert_eq!(merged[2].expires_unix_secs, 3000, "later expiry wins");
        assert!(merged[2].include_subdomains, "winner's policy is kept");
        // Symmetric: argument order does not matter.
        assert_eq!(merge_hsts_snapshots(&b, &a), merged);
    }

    // -- Referrer-Policy ----------------------------------------------

    #[test]
    fn referrer_policy_parsing_and_default() {
        assert_eq!(
            ReferrerPolicy::parse("No-Referrer"),
            Some(ReferrerPolicy::NoReferrer)
        );
        assert_eq!(
            ReferrerPolicy::parse("strict-origin-when-cross-origin"),
            Some(ReferrerPolicy::StrictOriginWhenCrossOrigin)
        );
        assert_eq!(ReferrerPolicy::parse("bogus"), None);
        // Last recognised token wins.
        assert_eq!(
            referrer_policy_from_header(Some("origin, no-referrer")),
            ReferrerPolicy::NoReferrer
        );
        assert_eq!(
            referrer_policy_from_header(Some("bogus")),
            ReferrerPolicy::StrictOriginWhenCrossOrigin
        );
        assert_eq!(
            referrer_policy_from_header(None),
            ReferrerPolicy::StrictOriginWhenCrossOrigin
        );
    }

    #[test]
    fn referrer_matrix() {
        let doc = url("https://example.com/dir/page?x=1#frag");
        let same = url("https://example.com/other");
        let cross = url("https://cdn.other.net/res");
        let downgrade = url("http://example.com/down");
        let full = "https://example.com/dir/page?x=1";
        let origin = "https://example.com/";
        // no-referrer: never.
        assert_eq!(
            referrer_header(&doc, &same, ReferrerPolicy::NoReferrer),
            None
        );
        // same-origin: same → full, cross → none.
        assert_eq!(
            referrer_header(&doc, &same, ReferrerPolicy::SameOrigin).as_deref(),
            Some(full)
        );
        assert_eq!(
            referrer_header(&doc, &cross, ReferrerPolicy::SameOrigin),
            None
        );
        // strict-origin: origin everywhere except downgrade.
        assert_eq!(
            referrer_header(&doc, &cross, ReferrerPolicy::StrictOrigin).as_deref(),
            Some(origin)
        );
        assert_eq!(
            referrer_header(&doc, &downgrade, ReferrerPolicy::StrictOrigin),
            None
        );
        // strict-origin-when-cross-origin (the default).
        assert_eq!(
            referrer_header(&doc, &same, ReferrerPolicy::StrictOriginWhenCrossOrigin).as_deref(),
            Some(full)
        );
        assert_eq!(
            referrer_header(&doc, &cross, ReferrerPolicy::StrictOriginWhenCrossOrigin).as_deref(),
            Some(origin)
        );
        assert_eq!(
            referrer_header(
                &doc,
                &downgrade,
                ReferrerPolicy::StrictOriginWhenCrossOrigin
            ),
            None
        );
        // origin-when-cross-origin: origin even on downgrade.
        assert_eq!(
            referrer_header(&doc, &downgrade, ReferrerPolicy::OriginWhenCrossOrigin).as_deref(),
            Some(origin)
        );
        // unsafe-url: full always (fragment stripped).
        assert_eq!(
            referrer_header(&doc, &downgrade, ReferrerPolicy::UnsafeUrl).as_deref(),
            Some(full)
        );
        // origin: none on downgrade, origin cross-origin.
        assert_eq!(
            referrer_header(&doc, &downgrade, ReferrerPolicy::Origin),
            None
        );
        assert_eq!(
            referrer_header(&doc, &cross, ReferrerPolicy::Origin).as_deref(),
            Some(origin)
        );
    }

    #[test]
    fn referrer_strips_userinfo_and_fragment() {
        let doc = url("https://user:pass@example.com/page#section");
        let req = url("https://other.net/a");
        let value = referrer_header(&doc, &req, ReferrerPolicy::UnsafeUrl).expect("sent");
        assert_eq!(value, "https://example.com/page");
    }

    #[test]
    fn origin_header_value_follows_fetch_append_rules() {
        let doc = url("https://example.com/dir/page");
        let same = url("https://example.com/other");
        let cross = url("https://cdn.other.net/res");
        let downgrade = url("http://example.com/down");
        let origin = "https://example.com";
        // CORS mode appends the origin unchanged: any method,
        // any referrer policy (Fetch step 3).
        assert_eq!(
            origin_header_value(&doc, &cross, origin, ReferrerPolicy::NoReferrer, true, true)
                .as_deref(),
            Some(origin)
        );
        assert_eq!(
            origin_header_value(
                &doc,
                &cross,
                origin,
                ReferrerPolicy::NoReferrer,
                true,
                false
            )
            .as_deref(),
            Some(origin)
        );
        // Non-CORS GET/HEAD appends nothing.
        assert_eq!(
            origin_header_value(&doc, &cross, origin, ReferrerPolicy::UnsafeUrl, false, true),
            None
        );
        // no-referrer: null for a non-CORS POST, same-origin too.
        assert_eq!(
            origin_header_value(
                &doc,
                &same,
                origin,
                ReferrerPolicy::NoReferrer,
                false,
                false
            )
            .as_deref(),
            Some("null")
        );
        // same-origin policy: null only cross-origin.
        assert_eq!(
            origin_header_value(
                &doc,
                &cross,
                origin,
                ReferrerPolicy::SameOrigin,
                false,
                false
            )
            .as_deref(),
            Some("null")
        );
        assert_eq!(
            origin_header_value(
                &doc,
                &same,
                origin,
                ReferrerPolicy::SameOrigin,
                false,
                false
            )
            .as_deref(),
            Some(origin)
        );
        // The strict-* trio (and no-referrer-when-downgrade):
        // null only on an https -> non-https downgrade.
        for policy in [
            ReferrerPolicy::NoReferrerWhenDowngrade,
            ReferrerPolicy::StrictOrigin,
            ReferrerPolicy::StrictOriginWhenCrossOrigin,
        ] {
            assert_eq!(
                origin_header_value(&doc, &downgrade, origin, policy, false, false).as_deref(),
                Some("null"),
                "{policy:?} downgrade"
            );
            assert_eq!(
                origin_header_value(&doc, &cross, origin, policy, false, false).as_deref(),
                Some(origin),
                "{policy:?} cross-origin https"
            );
        }
        // `origin` is not in Fetch's switch: unchanged even on
        // downgrade, unlike its Referer suppression.
        assert_eq!(
            origin_header_value(
                &doc,
                &downgrade,
                origin,
                ReferrerPolicy::Origin,
                false,
                false
            )
            .as_deref(),
            Some(origin)
        );
        assert_eq!(
            origin_header_value(
                &doc,
                &downgrade,
                origin,
                ReferrerPolicy::UnsafeUrl,
                false,
                false
            )
            .as_deref(),
            Some(origin)
        );
        // A tainted (already `null`) serialisation stays `null`.
        assert_eq!(
            origin_header_value(
                &doc,
                &cross,
                "null",
                ReferrerPolicy::UnsafeUrl,
                false,
                false
            )
            .as_deref(),
            Some("null")
        );
    }

    // -- Permissions-Policy -------------------------------------------

    #[test]
    fn permissions_policy_parses_and_gates() {
        let p = PermissionsPolicy::parse("camera=(self \"https://example.com\"), microphone=*");
        assert!(p.is_allowed(
            "camera",
            "https://example.com",
            "https://example.com",
            "https://example.com"
        ));
        // The camera self list must not allow a different origin.
        assert!(!p.is_allowed(
            "camera",
            "https://evil.example",
            "https://example.com",
            "https://example.com"
        ));
        assert!(p.is_allowed(
            "microphone",
            "https://anything.example",
            "https://example.com",
            "https://example.com"
        ));
        // Absent feature: not granted by the header surface.
        assert!(!p.is_allowed(
            "geolocation",
            "https://example.com",
            "https://example.com",
            "https://example.com"
        ));
        assert!(p.is_allowed_with_default(
            "geolocation",
            "https://example.com",
            "https://example.com",
            "https://example.com",
            true
        ));
    }

    #[test]
    fn permissions_policy_empty_means_deny_all_not_default() {
        let p = PermissionsPolicy::parse("camera=()");
        assert!(p.declares("camera"));
        assert!(!p.is_allowed(
            "camera",
            "https://example.com",
            "https://example.com",
            "https://example.com"
        ));
        let p2 = PermissionsPolicy::parse("camera");
        assert!(p2.declares("camera"));
        assert!(!p2.is_allowed(
            "camera",
            "https://example.com",
            "https://example.com",
            "https://example.com"
        ));
    }

    #[test]
    fn permissions_policy_src_and_self() {
        let p = PermissionsPolicy::parse("fullscreen=(src), autoplay=self");
        assert!(p.is_allowed(
            "fullscreen",
            "https://frames.example",
            "https://parent.example",
            "https://frames.example"
        ));
        assert!(!p.is_allowed(
            "fullscreen",
            "https://parent.example",
            "https://parent.example",
            "https://frames.example"
        ));
        assert!(p.is_allowed(
            "autoplay",
            "https://parent.example",
            "https://parent.example",
            "https://frames.example"
        ));
        assert!(!p.is_allowed(
            "autoplay",
            "https://frames.example",
            "https://parent.example",
            "https://frames.example"
        ));
    }

    // -- COOP / COEP / CORP ----------------------------------------------

    #[test]
    fn coop_parsing_and_isolation() {
        assert_eq!(CoopValue::parse("same-origin"), CoopValue::SameOrigin);
        assert_eq!(
            CoopValue::parse("SAME-ORIGIN-ALLOW-POPUPS"),
            CoopValue::SameOriginAllowPopups
        );
        assert_eq!(CoopValue::parse("bogus"), CoopValue::UnsafeNone);
        assert_eq!(
            cross_origin_isolation(CoopValue::SameOrigin, "require-corp"),
            CrossOriginIsolation::Isolated
        );
        assert_eq!(
            cross_origin_isolation(CoopValue::SameOrigin, "credentialless"),
            CrossOriginIsolation::Isolated
        );
        assert_eq!(
            cross_origin_isolation(CoopValue::SameOriginAllowPopups, "require-corp"),
            CrossOriginIsolation::NotIsolated
        );
        assert_eq!(
            cross_origin_isolation(CoopValue::SameOrigin, "unsafe-none"),
            CrossOriginIsolation::NotIsolated
        );
    }

    #[test]
    fn coep_and_corp_decisions() {
        // Same-origin always allowed under require-corp.
        assert_eq!(
            coep_decision("require-corp", true, false, None),
            CoepDecision::Allowed
        );
        // Cross-origin without CORP: blocked.
        assert_eq!(
            coep_decision("require-corp", false, false, None),
            CoepDecision::Blocked
        );
        // Cross-origin with CORP cross-origin: allowed.
        assert_eq!(
            coep_decision("require-corp", false, false, Some("cross-origin")),
            CoepDecision::Allowed
        );
        assert_eq!(
            coep_decision("require-corp", false, false, Some("bogus")),
            CoepDecision::Blocked
        );
        // Same-site CORP covers a same-site (cross-origin) fetch,
        // not a cross-site one.
        assert_eq!(
            coep_decision("require-corp", false, true, Some("same-site")),
            CoepDecision::Allowed
        );
        assert_eq!(
            coep_decision("require-corp", false, false, Some("same-site")),
            CoepDecision::Blocked
        );
        // No COEP: allowed.
        assert_eq!(coep_decision("", false, false, None), CoepDecision::Allowed);
        // CORP verdicts.
        assert_eq!(
            corp_decision(Some("same-origin"), true, false),
            CorpDecision::Allowed
        );
        // Same-site but not same-origin under same-origin CORP: blocked.
        assert_eq!(
            corp_decision(Some("same-origin"), false, true),
            CorpDecision::Blocked
        );
        assert_eq!(
            corp_decision(Some("same-site"), false, true),
            CorpDecision::Allowed
        );
        assert_eq!(
            corp_decision(Some("same-site"), false, false),
            CorpDecision::Blocked
        );
        assert_eq!(
            corp_decision(Some("cross-origin"), false, false),
            CorpDecision::Allowed
        );
        assert_eq!(corp_decision(None, false, false), CorpDecision::Allowed);
    }

    // -- CORS ------------------------------------------------------------

    #[test]
    fn cors_simple_request_rules() {
        assert!(is_simple_request("GET", &[]));
        assert!(is_simple_request(
            "POST",
            &[("content-type".into(), "text/plain; charset=utf-8".into())]
        ));
        assert!(!is_simple_request("DELETE", &[]));
        assert!(!is_simple_request(
            "GET",
            &[("x-custom".into(), "1".into())]
        ));
        assert!(!is_simple_request(
            "POST",
            &[("content-type".into(), "application/json".into())]
        ));
        assert!(is_simple_request("GET", &[("accept".into(), "*/*".into())]));
    }

    #[test]
    fn cors_preflight_requires_acao_and_coverage() {
        let headers = vec![
            (
                "access-control-allow-origin".to_string(),
                "https://example.com".to_string(),
            ),
            (
                "access-control-allow-methods".to_string(),
                "GET, POST".to_string(),
            ),
            (
                "access-control-allow-headers".to_string(),
                "x-token".to_string(),
            ),
        ];
        assert_eq!(
            check_preflight(
                &headers,
                "https://example.com",
                "POST",
                &["x-token".into()],
                false
            ),
            CorsPreflightVerdict::Allowed
        );
        // Wrong origin.
        assert!(matches!(
            check_preflight(
                &headers,
                "https://evil.example",
                "POST",
                &["x-token".into()],
                false
            ),
            CorsPreflightVerdict::Refused(_)
        ));
        // Method not covered.
        assert!(matches!(
            check_preflight(&headers, "https://example.com", "DELETE", &[], false),
            CorsPreflightVerdict::Refused(_)
        ));
        // Header not covered.
        assert!(matches!(
            check_preflight(
                &headers,
                "https://example.com",
                "GET",
                &["x-other".into()],
                false
            ),
            CorsPreflightVerdict::Refused(_)
        ));
        // Wildcard with credentials: refused.
        let star = vec![
            ("access-control-allow-origin".to_string(), "*".to_string()),
            (
                "access-control-allow-methods".to_string(),
                "GET".to_string(),
            ),
        ];
        assert!(matches!(
            check_preflight(&star, "https://example.com", "GET", &[], true),
            CorsPreflightVerdict::Refused(_)
        ));
        assert_eq!(
            check_preflight(&star, "https://example.com", "GET", &[], false),
            CorsPreflightVerdict::Allowed
        );
    }

    #[test]
    fn cors_preflight_content_type_coverage_and_credentials() {
        // M3-07 review round 1: `Content-Type` listed in
        // header_names carries a non-safelisted value (the
        // caller only lists it then), so missing ACAH coverage
        // must refuse — the name-only safelist exemption used
        // to wave it through.
        let uncovered = vec![
            (
                "access-control-allow-origin".to_string(),
                "https://example.com".to_string(),
            ),
            (
                "access-control-allow-methods".to_string(),
                "PUT".to_string(),
            ),
        ];
        assert!(matches!(
            check_preflight(
                &uncovered,
                "https://example.com",
                "PUT",
                &["content-type".into()],
                false
            ),
            CorsPreflightVerdict::Refused(_)
        ));
        // Covered content-type is allowed.
        let mut covered = uncovered.clone();
        covered.push((
            "access-control-allow-headers".to_string(),
            "content-type".to_string(),
        ));
        assert_eq!(
            check_preflight(
                &covered,
                "https://example.com",
                "PUT",
                &["content-type".into()],
                false
            ),
            CorsPreflightVerdict::Allowed
        );
        // Credentialed requests require the explicit grant.
        assert!(matches!(
            check_preflight(
                &covered,
                "https://example.com",
                "PUT",
                &["content-type".into()],
                true
            ),
            CorsPreflightVerdict::Refused(_)
        ));
        let mut credentialed = covered.clone();
        credentialed.push((
            "access-control-allow-credentials".to_string(),
            "true".to_string(),
        ));
        assert_eq!(
            check_preflight(
                &credentialed,
                "https://example.com",
                "PUT",
                &["content-type".into()],
                true
            ),
            CorsPreflightVerdict::Allowed
        );
        // CORS-safelisted methods need no Access-Control-Allow-
        // Methods listing (Fetch §3.2.5; critical-review
        // round 2): a POST preflight answered with origin and
        // header grants only still authorises.
        let no_methods = vec![
            (
                "access-control-allow-origin".to_string(),
                "https://example.com".to_string(),
            ),
            (
                "access-control-allow-headers".to_string(),
                "content-type".to_string(),
            ),
        ];
        assert_eq!(
            check_preflight(
                &no_methods,
                "https://example.com",
                "POST",
                &["content-type".into()],
                false
            ),
            CorsPreflightVerdict::Allowed
        );
        // A non-safelisted method still needs its listing.
        assert!(matches!(
            check_preflight(
                &no_methods,
                "https://example.com",
                "PUT",
                &["content-type".into()],
                false
            ),
            CorsPreflightVerdict::Refused(_)
        ));
        // A non-"true" ACAC value does not count.
        let mut false_acac = covered.clone();
        false_acac.push((
            "access-control-allow-credentials".to_string(),
            "false".to_string(),
        ));
        assert!(matches!(
            check_preflight(
                &false_acac,
                "https://example.com",
                "PUT",
                &["content-type".into()],
                true
            ),
            CorsPreflightVerdict::Refused(_)
        ));
    }

    #[test]
    fn cors_exposed_headers_union() {
        let headers = vec![
            ("content-type".to_string(), "text/html".to_string()),
            ("x-total-count".to_string(), "42".to_string()),
            ("x-secret".to_string(), "s".to_string()),
        ];
        let exposed = exposed_headers(&headers, Some("x-total-count"), false);
        assert!(exposed.contains(&"content-type".to_string()));
        assert!(exposed.contains(&"x-total-count".to_string()));
        assert!(!exposed.contains(&"x-secret".to_string()));
        let all = exposed_headers(&headers, Some("*"), false);
        assert!(all.contains(&"x-secret".to_string()));
        let none_star = exposed_headers(&headers, Some("*"), true);
        assert!(!none_star.contains(&"x-secret".to_string()));
    }

    #[test]
    fn cors_preflight_cache_duration_defaults_and_caps() {
        let with = |value: &str| vec![("access-control-max-age".to_string(), value.to_string())];
        // Absent and malformed values take the 5-second default.
        assert_eq!(cors_preflight_cache_duration(&[]), Duration::from_secs(5));
        assert_eq!(
            cors_preflight_cache_duration(&with("soon")),
            Duration::from_secs(5)
        );
        assert_eq!(
            cors_preflight_cache_duration(&with("-30")),
            Duration::from_secs(5)
        );
        assert_eq!(
            cors_preflight_cache_duration(&with("1.5")),
            Duration::from_secs(5)
        );
        // A sane advertised value is honoured verbatim, zero
        // included (no caching).
        assert_eq!(
            cors_preflight_cache_duration(&with("600")),
            Duration::from_secs(600)
        );
        assert_eq!(
            cors_preflight_cache_duration(&with("0")),
            Duration::from_secs(0)
        );
        // The Fetch cap applies above 7200 seconds; the header
        // name is matched case-insensitively.
        assert_eq!(
            cors_preflight_cache_duration(&with("999999")),
            Duration::from_secs(7200)
        );
        // An all-digits value too large for `u64` saturates to
        // the cap, not the 5-second default (which is only for
        // absent or unparseable values).
        assert_eq!(
            cors_preflight_cache_duration(&with("99999999999999999999")),
            Duration::from_secs(7200)
        );
        let upper = vec![("Access-Control-Max-Age".to_string(), "42".to_string())];
        assert_eq!(
            cors_preflight_cache_duration(&upper),
            Duration::from_secs(42)
        );
    }

    #[test]
    fn cors_actual_response_requires_authorising_origin() {
        let exact = vec![(
            "access-control-allow-origin".to_string(),
            "https://example.com".to_string(),
        )];
        assert_eq!(
            check_cors_actual_response(&exact, "https://example.com", false),
            CorsActualResponseVerdict::Allowed
        );
        // Missing grant refuses.
        assert!(matches!(
            check_cors_actual_response(&[], "https://example.com", false),
            CorsActualResponseVerdict::Refused(_)
        ));
        // Wrong origin refuses.
        assert!(matches!(
            check_cors_actual_response(&exact, "https://evil.example", false),
            CorsActualResponseVerdict::Refused(_)
        ));
        // Wildcard: fine without credentials, refused with.
        let star = vec![("access-control-allow-origin".to_string(), "*".to_string())];
        assert_eq!(
            check_cors_actual_response(&star, "https://example.com", false),
            CorsActualResponseVerdict::Allowed
        );
        assert!(matches!(
            check_cors_actual_response(&star, "https://example.com", true),
            CorsActualResponseVerdict::Refused(_)
        ));
        // Credentialed exact-origin responses still need the
        // explicit credentials grant.
        assert!(matches!(
            check_cors_actual_response(&exact, "https://example.com", true),
            CorsActualResponseVerdict::Refused(_)
        ));
        let mut credentialed = exact.clone();
        credentialed.push((
            "access-control-allow-credentials".to_string(),
            "TRUE".to_string(),
        ));
        assert_eq!(
            check_cors_actual_response(&credentialed, "https://example.com", true),
            CorsActualResponseVerdict::Allowed
        );
        // An opaque (`null`) origin matches only an explicit
        // `null` grant (the cross-origin-redirect case).
        let null_grant = vec![(
            "access-control-allow-origin".to_string(),
            "null".to_string(),
        )];
        assert_eq!(
            check_cors_actual_response(&null_grant, "null", false),
            CorsActualResponseVerdict::Allowed
        );
        assert!(matches!(
            check_cors_actual_response(&exact, "null", false),
            CorsActualResponseVerdict::Refused(_)
        ));
    }

    // -- CSP parsing -----------------------------------------------------

    #[test]
    fn csp_parse_directives_first_wins_and_serialise() {
        let policy = CspPolicy::parse(
            "default-src 'self'; script-src 'self' https://cdn.example; script-src 'none'",
        );
        assert_eq!(policy.directives().len(), 2);
        let script = policy.directive("script-src").expect("script-src");
        assert_eq!(script.sources.len(), 2);
        assert_eq!(
            policy.serialise(),
            "default-src 'self'; script-src 'self' https://cdn.example"
        );
    }

    #[test]
    fn csp_url_allows_self_scheme_and_host() {
        let policy = CspPolicy::parse("default-src 'self'; img-src https: *.cdn.example data:");
        let doc = url("https://example.com/page");
        assert!(csp_allows_url(
            &policy,
            CspFetchKind::Img,
            &doc,
            &url("https://cdn.example/a.png")
        )
        .is_allowed());
        assert!(csp_allows_url(
            &policy,
            CspFetchKind::Img,
            &doc,
            &url("https://images.cdn.example/a.png")
        )
        .is_allowed());
        assert!(csp_allows_url(&policy, CspFetchKind::Img, &doc, &url("data:,x")).is_allowed());
        assert!(!csp_allows_url(
            &policy,
            CspFetchKind::Img,
            &doc,
            &url("http://evil.example/a.png")
        )
        .is_allowed());
        // script falls back to default-src 'self'.
        assert!(csp_allows_url(
            &policy,
            CspFetchKind::ScriptElem,
            &doc,
            &url("https://example.com/app.js")
        )
        .is_allowed());
        assert!(!csp_allows_url(
            &policy,
            CspFetchKind::ScriptElem,
            &doc,
            &url("https://cdn.example/app.js")
        )
        .is_allowed());
    }

    #[test]
    fn csp_none_and_mixed_none() {
        let doc = url("https://example.com/");
        let deny = CspPolicy::parse("object-src 'none'");
        assert!(!csp_allows_url(
            &deny,
            CspFetchKind::Object,
            &doc,
            &url("https://example.com/x.swf")
        )
        .is_allowed());
        // 'none' alongside others is dropped per spec.
        let mixed = CspPolicy::parse("img-src 'none' https:");
        assert!(csp_allows_url(
            &mixed,
            CspFetchKind::Img,
            &doc,
            &url("https://a.example/x.png")
        )
        .is_allowed());
    }

    #[test]
    fn csp_inline_unsafe_nonce_and_hash_interaction() {
        let doc_text = b"alert(1)";
        // sha256 base64 of "alert(1)" — computed in-test via the same
        // vetted primitive so the fixture cannot drift from the code.
        let encoded = base64_encode(&Crypto::new().sha256(doc_text));
        let policy = CspPolicy::parse(&format!("script-src 'sha256-{encoded}'"));
        assert!(csp_allows_inline(&policy, CspFetchKind::ScriptElem, doc_text, None).is_allowed());
        assert!(
            !csp_allows_inline(&policy, CspFetchKind::ScriptElem, b"alert(2)", None).is_allowed()
        );
        // 'unsafe-inline' present alongside a hash: hash wins, the
        // unsafe-inline fallback is suppressed (CSP §6.8.2.2.3).
        let policy2 = CspPolicy::parse(&format!("script-src 'unsafe-inline' 'sha256-{encoded}'"));
        assert!(
            !csp_allows_inline(&policy2, CspFetchKind::ScriptElem, b"alert(2)", None).is_allowed()
        );
        assert!(csp_allows_inline(&policy2, CspFetchKind::ScriptElem, doc_text, None).is_allowed());
        // Nonce present: only the nonce authorises.
        let policy3 = CspPolicy::parse("script-src 'unsafe-inline' 'nonce-abc123'");
        assert!(csp_allows_inline(
            &policy3,
            CspFetchKind::ScriptElem,
            b"anything",
            Some("abc123")
        )
        .is_allowed());
        assert!(!csp_allows_inline(
            &policy3,
            CspFetchKind::ScriptElem,
            b"anything",
            Some("wrong")
        )
        .is_allowed());
        assert!(
            !csp_allows_inline(&policy3, CspFetchKind::ScriptElem, b"anything", None).is_allowed()
        );
        // Pure unsafe-inline.
        let policy4 = CspPolicy::parse("script-src 'unsafe-inline'");
        assert!(csp_allows_inline(&policy4, CspFetchKind::ScriptElem, b"x", None).is_allowed());
        // No script directive at all: unrestricted.
        let policy5 = CspPolicy::parse("img-src https:");
        assert!(csp_allows_inline(&policy5, CspFetchKind::ScriptElem, b"x", None).is_allowed());
    }

    #[test]
    fn csp_eval_and_wildcard_and_host_port_path() {
        let p = CspPolicy::parse("script-src 'self' 'unsafe-eval'");
        assert!(csp_allows_eval(&p));
        let p2 = CspPolicy::parse("script-src 'self'");
        assert!(!csp_allows_eval(&p2));
        let doc = url("https://example.com/");
        let p3 = CspPolicy::parse("img-src *");
        assert!(
            csp_allows_url(&p3, CspFetchKind::Img, &doc, &url("http://a.example/x.png"))
                .is_allowed()
        );
        // Host with explicit port and path prefix.
        let p4 = CspPolicy::parse("script-src https://cdn.example:8443/lib/");
        assert!(csp_allows_url(
            &p4,
            CspFetchKind::ScriptElem,
            &doc,
            &url("https://cdn.example:8443/lib/app.js")
        )
        .is_allowed());
        assert!(!csp_allows_url(
            &p4,
            CspFetchKind::ScriptElem,
            &doc,
            &url("https://cdn.example:8443/other/app.js")
        )
        .is_allowed());
        assert!(!csp_allows_url(
            &p4,
            CspFetchKind::ScriptElem,
            &doc,
            &url("https://cdn.example/lib/app.js")
        )
        .is_allowed());
        assert!(!csp_allows_url(
            &p4,
            CspFetchKind::ScriptElem,
            &doc,
            &url("http://cdn.example:8443/lib/app.js")
        )
        .is_allowed());
    }

    #[test]
    fn csp_eval_ignores_script_src_elem_and_attr() {
        // CSP Level 3 §6.1.10: 'unsafe-eval' is a global page
        // flag decided by script-src (or default-src), never by
        // script-src-elem / script-src-attr.
        let p_elem_only = CspPolicy::parse("script-src 'self'; script-src-elem 'unsafe-eval'");
        assert!(
            !csp_allows_eval(&p_elem_only),
            "script-src-elem 'unsafe-eval' must not grant eval when script-src lacks it"
        );
        let p_attr_only = CspPolicy::parse("script-src 'self'; script-src-attr 'unsafe-eval'");
        assert!(!csp_allows_eval(&p_attr_only));
        // The reverse shapes: script-src grants, the elem/attr
        // directives withhold — eval follows script-src.
        let p_rev_elem = CspPolicy::parse("script-src 'unsafe-eval'; script-src-elem 'none'");
        assert!(csp_allows_eval(&p_rev_elem));
        let p_rev_attr = CspPolicy::parse("script-src 'unsafe-eval'; script-src-attr 'none'");
        assert!(csp_allows_eval(&p_rev_attr));
        // No script-src: default-src decides, even with an
        // elem directive present in either direction.
        let p_default_grants =
            CspPolicy::parse("default-src 'unsafe-eval'; script-src-elem 'none'");
        assert!(csp_allows_eval(&p_default_grants));
        let p_default_withholds =
            CspPolicy::parse("default-src 'self'; script-src-elem 'unsafe-eval'");
        assert!(!csp_allows_eval(&p_default_withholds));
    }

    #[test]
    fn csp_ipv6_host_source_matches() {
        // A bracketed IPv6 host source must match the
        // bracket-stripped request host.
        let doc = url("https://example.com/");
        let policy = CspPolicy::parse("default-src [::1]");
        assert!(
            csp_allows_url(&policy, CspFetchKind::Img, &doc, &url("http://[::1]/x.png"))
                .is_allowed()
        );
        assert!(
            !csp_allows_url(&policy, CspFetchKind::Img, &doc, &url("http://[::2]/x.png"))
                .is_allowed()
        );
        // Bracketed literal with an explicit port.
        let port_policy = CspPolicy::parse("img-src [::1]:8443");
        assert!(csp_allows_url(
            &port_policy,
            CspFetchKind::Img,
            &doc,
            &url("http://[::1]:8443/x.png")
        )
        .is_allowed());
        assert!(!csp_allows_url(
            &port_policy,
            CspFetchKind::Img,
            &doc,
            &url("http://[::1]/x.png")
        )
        .is_allowed());
        // Serialisation re-brackets the literal.
        assert!(
            policy.serialise().contains("[::1]"),
            "{}",
            policy.serialise()
        );
    }

    #[test]
    fn csp_known_hash_known_answer() {
        // SHA-256("abc") base64 is the FIPS-known
        // `ungWv48Bz+pBQUDeXa4iI7ADYaOWF3qctBD/YfIAFa0=`.
        let policy =
            CspPolicy::parse("script-src 'sha256-ungWv48Bz+pBQUDeXa4iI7ADYaOWF3qctBD/YfIAFa0='");
        assert!(csp_allows_inline(&policy, CspFetchKind::ScriptElem, b"abc", None).is_allowed());
        assert!(!csp_allows_inline(&policy, CspFetchKind::ScriptElem, b"abcd", None).is_allowed());
    }

    #[test]
    fn frame_ancestors_and_x_frame_options() {
        let policy = CspPolicy::parse("frame-ancestors 'self' https://partner.example");
        let doc = url("https://example.com/page");
        assert!(csp_allows_frame_ancestor(
            &policy,
            &doc,
            &url("https://example.com/top")
        ));
        assert!(csp_allows_frame_ancestor(
            &policy,
            &doc,
            &url("https://partner.example/top")
        ));
        assert!(!csp_allows_frame_ancestor(
            &policy,
            &doc,
            &url("https://evil.example/top")
        ));
        assert!(!x_frame_options_allows(Some("DENY"), true));
        assert!(x_frame_options_allows(Some("SAMEORIGIN"), true));
        assert!(!x_frame_options_allows(Some("SAMEORIGIN"), false));
        assert!(x_frame_options_allows(
            Some("ALLOW-FROM https://x.example"),
            false
        ));
        assert!(x_frame_options_allows(None, false));
    }

    #[test]
    fn form_action_and_base_uri() {
        let doc = url("https://example.com/form");
        let policy = CspPolicy::parse("form-action 'self'; base-uri 'self'");
        assert!(csp_allows_form_action(
            &policy,
            &doc,
            &url("https://example.com/submit")
        ));
        assert!(!csp_allows_form_action(
            &policy,
            &doc,
            &url("https://evil.example/submit")
        ));
        assert!(csp_allows_base_uri(
            &policy,
            &doc,
            &url("https://example.com/assets/")
        ));
        assert!(!csp_allows_base_uri(
            &policy,
            &doc,
            &url("https://evil.example/")
        ));
    }

    #[test]
    fn sri_verification() {
        let content = b"body content";
        let encoded = base64_encode(&Crypto::new().sha256(content));
        assert!(sri_matches(&format!("sha256-{encoded}"), content));
        assert!(!sri_matches(&format!("sha256-{encoded}"), b"tampered"));
        assert!(!sri_matches("sha384-AAAA", content));
        assert!(!sri_matches("", content));
    }

    #[test]
    fn response_bundle_intersects_policies() {
        let headers = vec![
            (
                "Content-Security-Policy".to_string(),
                "script-src 'self'".to_string(),
            ),
            (
                "Content-Security-Policy".to_string(),
                "script-src https://cdn.example".to_string(),
            ),
            (
                "Strict-Transport-Security".to_string(),
                "max-age=100".to_string(),
            ),
            ("Referrer-Policy".to_string(), "no-referrer".to_string()),
        ];
        let bundle = ResponseSecurityHeaders::collect(&headers);
        assert_eq!(bundle.content_security_policies.len(), 2);
        let doc = url("https://example.com/page");
        // Intersection: a URL must satisfy both policies.
        assert!(!bundle
            .csp_allows(
                CspFetchKind::ScriptElem,
                &doc,
                &url("https://example.com/a.js")
            )
            .is_allowed());
        assert!(!bundle
            .csp_allows(
                CspFetchKind::ScriptElem,
                &doc,
                &url("https://cdn.example/a.js")
            )
            .is_allowed());
        assert_eq!(bundle.referrer_policy(), ReferrerPolicy::NoReferrer);
        let hsts = bundle
            .strict_transport_security
            .as_deref()
            .map(parse_hsts)
            .expect("some")
            .expect("parses");
        assert_eq!(hsts.max_age, Duration::from_secs(100));
    }

    #[test]
    fn framing_requires_both_headers_to_permit() {
        let headers = vec![
            ("X-Frame-Options".to_string(), "SAMEORIGIN".to_string()),
            (
                "Content-Security-Policy".to_string(),
                "frame-ancestors 'none'".to_string(),
            ),
        ];
        let bundle = ResponseSecurityHeaders::collect(&headers);
        let doc = url("https://example.com/page");
        assert!(!bundle.framing_allowed(&doc, &url("https://example.com/top")));
    }

    #[test]
    fn base64_round_trip_and_rejection() {
        for data in [
            &b""[..],
            b"f",
            b"fo",
            b"foo",
            b"foob",
            b"fooba",
            b"foobar",
            &[0u8, 255, 128][..],
        ] {
            let encoded = base64_encode(data);
            // Empty input encodes to empty and decodes to empty.
            if data.is_empty() {
                assert_eq!(encoded, "");
                continue;
            }
            assert_eq!(base64_decode(&encoded).as_deref(), Some(data));
        }
        assert_eq!(base64_decode("!!!"), None);
        assert_eq!(base64_decode("YWI"), None); // bad length
        assert_eq!(base64_decode("YWI="), Some(b"ab".to_vec()));
    }

    #[test]
    fn constant_time_eq_basics() {
        assert!(constant_time_eq(b"abc", b"abc"));
        assert!(!constant_time_eq(b"abc", b"abd"));
        assert!(!constant_time_eq(b"abc", b"abcd"));
        assert!(constant_time_eq(b"", b""));
    }

    #[test]
    fn wildcard_csp_allows_network_schemes_only() {
        let policy = CspPolicy::parse("default-src *");
        let doc = url("https://example.com/");
        assert!(csp_allows_url(
            &policy,
            CspFetchKind::Img,
            &doc,
            &url("http://a.example/x.png")
        )
        .is_allowed());
        assert!(!csp_allows_url(&policy, CspFetchKind::Img, &doc, &url("data:,x")).is_allowed());
    }

    #[test]
    fn worker_chain_falls_back_through_child_and_script() {
        let policy = CspPolicy::parse("script-src https://cdn.example");
        let doc = url("https://example.com/");
        // worker-src absent, child-src absent → script-src.
        assert!(csp_allows_url(
            &policy,
            CspFetchKind::Worker,
            &doc,
            &url("https://cdn.example/w.js")
        )
        .is_allowed());
    }
}
