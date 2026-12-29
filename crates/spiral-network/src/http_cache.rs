//! The RFC 9111 memory HTTP cache (M3-62, ADR 0052).
//!
//! A private (non-shared) cache living inside the renderer's
//! [`Client`](crate::Client): entries hold the wire
//! representation (encoded body, original headers) so decode
//! stays orthogonal, and are partitioned by
//! [`StorageKey`](spiral_context::StorageKey) exactly like
//! cookies and web storage — one top-level site cannot use or
//! probe another site's cached responses. Within a partition,
//! variants are selected by the stored `Vary` fields against
//! the current request headers.
//!
//! Implemented subset of RFC 9111 (the remainder is named in
//! ADR 0052 and owned by follow-up tasks): freshness from
//! `max-age` / `Expires` / the `Last-Modified` heuristic, age
//! from `Date` + `Age`, request directives `no-store`,
//! `no-cache`, `max-age`, `min-fresh`, `max-stale`,
//! `only-if-cached` (decided by the caller), response
//! directives `no-store`, `no-cache`, `must-revalidate`,
//! `public`; storable statuses are the RFC 9111 §3 default set
//! plus any status with explicit freshness (206 partial
//! content and standalone 304 responses are never stored, and
//! neither are redirect responses carrying a `Location`);
//! conditional revalidation with
//! `ETag`/`Last-Modified` and §4.3.4 header merging on 304.
//! `s-maxage` is honoured only as an explicit-freshness signal
//! for the Authorization rule: this is a private cache, where
//! `s-maxage` does not apply. Redirect hops, `HEAD` updates and
//! ranges are not cached yet (see ADR 0052 leftovers).
//!
//! The cache is bounded by total bytes with LRU eviction.
//! Times are passed in (`now`) so freshness logic is testable
//! without sleeps.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use spiral_context::StorageKey;

/// Default total size budget for the memory cache.
pub const DEFAULT_CACHE_MAX_BYTES: usize = 32 * 1024 * 1024;

/// Hard cap on entry count, whatever the byte budget allows.
const MAX_ENTRIES: usize = 4096;

/// Clamp for absurd freshness lifetimes from hostile headers.
const MAX_FRESHNESS: Duration = Duration::from_secs(86400 * 366 * 10);

/// Which stored variant a response belongs to: partition,
/// URL, and the `Vary` field/value pairs it was stored under.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct CacheKey {
    pub storage_key: StorageKey,
    pub url: String,
    pub vary: Vec<(String, String)>,
}

/// One stored wire response plus its freshness verdict data.
#[derive(Debug, Clone)]
pub(crate) struct CacheEntry {
    pub status: u16,
    /// Response headers as received (names lowercased by the
    /// client): the stored representation's own headers.
    pub headers: Vec<(String, String)>,
    /// Wire body (still `Content-Encoding`-coded).
    pub body: Vec<u8>,
    /// When the response was received (or last revalidated).
    pub stored_at: SystemTime,
    /// Instant at which freshness runs out (corrected for the
    /// initial age at store time).
    pub expires_at: SystemTime,
    /// Age already accrued when stored (`Age` header and
    /// `Date` skew), so [`Self::age_at`] stays honest.
    pub initial_age: Duration,
    pub must_revalidate: bool,
    pub no_cache: bool,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    /// `Vary` field → request value pairs, sorted by field.
    pub vary: Vec<(String, String)>,
}

impl CacheEntry {
    /// Age of this entry at `now` (initial age plus residence).
    #[must_use]
    pub fn age_at(&self, now: SystemTime) -> Duration {
        self.initial_age + now.duration_since(self.stored_at).unwrap_or_default()
    }
}

/// Lookup outcome for one request.
#[derive(Debug, Clone)]
pub(crate) enum CacheLookup {
    /// Serve without network (fresh, or stale but the request
    /// allows it via `max-stale`).
    Fresh(CacheKey, CacheEntry),
    /// Must revalidate (stale, `no-cache`, or past a request
    /// `max-age`/`min-fresh`) before serving.
    Stale(CacheKey, CacheEntry),
    /// Nothing stored matches; fetch unconditionally.
    Miss,
}

/// Parsed request `Cache-Control` directives (RFC 9111 §5.2).
#[derive(Debug, Clone, Default)]
pub(crate) struct RequestCacheControl {
    pub no_store: bool,
    pub no_cache: bool,
    pub only_if_cached: bool,
    pub max_age: Option<Duration>,
    pub min_fresh: Option<Duration>,
    /// `Some(None)` = `max-stale` without a value (any
    /// staleness allowed), `Some(Some(d))` = bounded.
    pub max_stale: Option<Option<Duration>>,
}

/// Parse the request directives from a request header list.
#[must_use]
pub(crate) fn parse_request_cache_control(headers: &[(String, String)]) -> RequestCacheControl {
    let directives = Directives::parse(headers);
    RequestCacheControl {
        no_store: directives.has("no-store"),
        no_cache: directives.has("no-cache"),
        only_if_cached: directives.has("only-if-cached"),
        max_age: directives.delta("max-age"),
        min_fresh: directives.delta("min-fresh"),
        // Bare `max-stale` allows any staleness; a value that
        // does not parse as a delta is ignored entirely
        // rather than read as unbounded.
        max_stale: match directives.value("max-stale") {
            None => None,
            Some(None) => Some(None),
            Some(Some(_)) => directives.delta("max-stale").map(Some),
        },
    }
}

/// Response directives parsed once per store/merge.
#[derive(Debug, Clone, Copy, Default)]
struct ResponseCacheControl {
    no_store: bool,
    no_cache: bool,
    must_revalidate: bool,
    public: bool,
    has_s_maxage: bool,
    max_age: Option<Duration>,
}

impl ResponseCacheControl {
    fn parse(headers: &[(String, String)]) -> Self {
        let directives = Directives::parse(headers);
        Self {
            no_store: directives.has("no-store"),
            no_cache: directives.has("no-cache"),
            must_revalidate: directives.has("must-revalidate"),
            public: directives.has("public"),
            has_s_maxage: directives.present("s-maxage"),
            max_age: directives.delta("max-age"),
        }
    }

    fn has_explicit_freshness(&self, headers: &[(String, String)]) -> bool {
        // Only a parseable `Expires` counts: an invalid value
        // is an explicit already-expired signal (see
        // `freshness`), not a freshness lifetime.
        self.max_age.is_some()
            || self.has_s_maxage
            || header_last(headers, "expires")
                .and_then(|v| parse_http_date(&v))
                .is_some()
    }
}

/// `Cache-Control` directives as `(name, value?)` pairs,
/// last occurrence of a name winning.
struct Directives(Vec<(String, Option<String>)>);

impl Directives {
    fn parse(headers: &[(String, String)]) -> Self {
        let mut out: Vec<(String, Option<String>)> = Vec::new();
        for value in header_values(headers, "cache-control") {
            for part in split_directives(&value) {
                let part = part.trim();
                if part.is_empty() {
                    continue;
                }
                let (name, value) = match part.split_once('=') {
                    Some((name, value)) => {
                        let value = value.trim();
                        let value = value
                            .strip_prefix('"')
                            .and_then(|v| v.strip_suffix('"'))
                            .unwrap_or(value)
                            .replace("\\\"", "\"")
                            .replace("\\\\", "\\");
                        (name.trim().to_ascii_lowercase(), Some(value))
                    }
                    None => (part.to_ascii_lowercase(), None),
                };
                out.retain(|(existing, _)| *existing != name);
                out.push((name, value));
            }
        }
        Self(out)
    }

    fn present(&self, name: &str) -> bool {
        self.0.iter().any(|(n, _)| n == name)
    }

    /// The winning raw value for `name`: outer `None` when
    /// the directive is absent, inner `None` when it carries
    /// no `=value`.
    fn value(&self, name: &str) -> Option<Option<String>> {
        self.0
            .iter()
            .rev()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.clone())
    }

    fn has(&self, name: &str) -> bool {
        self.present(name)
    }

    fn delta(&self, name: &str) -> Option<Duration> {
        let raw = self
            .0
            .iter()
            .rev()
            .find(|(n, _)| n == name)
            .and_then(|(_, v)| v.as_deref())?;
        let secs: u64 = raw.trim().parse().ok()?;
        Some(Duration::from_secs(secs.min(MAX_FRESHNESS.as_secs())))
    }
}

/// Split a combined directives value on commas outside quotes.
fn split_directives(value: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    let mut escaped = false;
    for ch in value.chars() {
        if escaped {
            current.push(ch);
            escaped = false;
        } else if ch == '\\' && in_quotes {
            current.push(ch);
            escaped = true;
        } else if ch == '"' {
            in_quotes = !in_quotes;
            current.push(ch);
        } else if ch == ',' && !in_quotes {
            parts.push(std::mem::take(&mut current));
        } else {
            current.push(ch);
        }
    }
    parts.push(current);
    parts
}

/// Every value of `name` (case-insensitive), in order.
#[must_use]
pub fn header_values(headers: &[(String, String)], name: &str) -> Vec<String> {
    headers
        .iter()
        .filter(|(n, _)| n.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.clone())
        .collect()
}

/// The last value of `name` (case-insensitive), matching the
/// client's header-map shape.
#[must_use]
pub fn header_last(headers: &[(String, String)], name: &str) -> Option<String> {
    headers
        .iter()
        .rev()
        .find(|(n, _)| n.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.clone())
}

/// One request header's value for `Vary` capture/matching:
/// last value, trimmed; missing reads as empty.
fn request_header_value(headers: &[(String, String)], name: &str) -> String {
    header_last(headers, name)
        .map(|v| v.trim().to_string())
        .unwrap_or_default()
}

/// `Vary` field names from response headers (lowercased,
/// deduped, order kept). `*` is returned as `"*"`.
fn vary_fields(headers: &[(String, String)]) -> Vec<String> {
    let mut fields: Vec<String> = Vec::new();
    for value in header_values(headers, "vary") {
        for token in value.split(',') {
            let field = token.trim().to_ascii_lowercase();
            if !field.is_empty() && !fields.contains(&field) {
                fields.push(field);
            }
        }
    }
    fields
}

/// Statuses cacheable by default (RFC 9111 §3), minus 206:
/// partial content is never stored whole-response here.
fn default_cacheable_status(status: u16) -> bool {
    matches!(
        status,
        200 | 203 | 204 | 300 | 301 | 308 | 404 | 405 | 410 | 414 | 501
    )
}

/// Whether a response may be stored at all, before size
/// accounting: cacheable status or explicit freshness, no
/// `no-store` on either side, the Authorization rule
/// (RFC 9111 §3.5), and no `Vary: *` or `Vary: Cookie`.
/// A standalone 304 is never a representation (it is only
/// meaningful folded into a stale entry), 206 partial
/// content is never stored whole-response, and a redirect
/// carrying a `Location` is never stored: redirect hops
/// are fetched live (ADR 0052 decision 5), including the
/// manual-mode final redirect the renderer navigation
/// path receives — caching those hops is M3-124.
#[must_use]
pub fn response_storable(
    status: u16,
    headers: &[(String, String)],
    request_authorization: bool,
    request_no_store: bool,
) -> bool {
    if status == 206 || status == 304 || request_no_store {
        return false;
    }
    if matches!(status, 301 | 302 | 303 | 307 | 308) && header_last(headers, "location").is_some() {
        return false;
    }
    let cc = ResponseCacheControl::parse(headers);
    if cc.no_store {
        return false;
    }
    if !default_cacheable_status(status) && !cc.has_explicit_freshness(headers) {
        return false;
    }
    if request_authorization && !(cc.public || cc.must_revalidate || cc.has_s_maxage) {
        return false;
    }
    if vary_fields(headers).iter().any(|field| field == "*") {
        return false;
    }
    // `Vary: Cookie` cannot be honoured here: the request
    // snapshot deliberately excludes the jar Cookie header
    // (it is computed inside the hop), so variant selection
    // on it would silently serve the wrong variant once
    // cookies change. Never store such responses.
    if vary_fields(headers).iter().any(|field| field == "cookie") {
        return false;
    }
    true
}

/// Freshness lifetime and initial age for a response received
/// at `now`: `max-age` wins, then `Expires`-`Date`, then the
/// RFC 9111 heuristic (10% of the `Last-Modified` age) for
/// default-cacheable statuses. A present but unparseable
/// `Expires` (the `Expires: 0` idiom included) means already
/// expired (RFC 9111 §5.3): lifetime zero, with no heuristic
/// fall-through. Every lifetime is clamped to
/// `MAX_FRESHNESS`.
fn freshness(status: u16, headers: &[(String, String)], now: SystemTime) -> (Duration, SystemTime) {
    let date_value = header_last(headers, "date").and_then(|v| parse_http_date(&v));
    let apparent_age = match date_value {
        Some(date) => now.duration_since(date).unwrap_or_default(),
        None => Duration::ZERO,
    };
    let age_header = header_last(headers, "age")
        .and_then(|v| v.trim().parse::<u64>().ok())
        .map(Duration::from_secs)
        .unwrap_or_default();
    let initial_age = apparent_age.max(age_header).min(MAX_FRESHNESS);

    let cc = ResponseCacheControl::parse(headers);
    let lifetime = if let Some(max_age) = cc.max_age {
        max_age
    } else if let Some(expires_raw) = header_last(headers, "expires") {
        // Present-but-invalid reads as already expired; the
        // heuristic below applies only with no `Expires`
        // field at all.
        match parse_http_date(&expires_raw) {
            Some(expires) => {
                let base = date_value.unwrap_or(now);
                expires.duration_since(base).unwrap_or_default()
            }
            None => Duration::ZERO,
        }
    } else if default_cacheable_status(status) {
        match header_last(headers, "last-modified").and_then(|v| parse_http_date(&v)) {
            Some(last_modified) => {
                let base = date_value.unwrap_or(now);
                base.duration_since(last_modified).unwrap_or_default() / 10
            }
            None => Duration::ZERO,
        }
    } else {
        Duration::ZERO
    };
    let remaining = lifetime.min(MAX_FRESHNESS).saturating_sub(initial_age);
    let expires_at = now.checked_add(remaining).unwrap_or(now);
    (initial_age, expires_at)
}

/// The byte cost charged against the cache budget.
fn entry_size(headers: &[(String, String)], body_len: usize) -> usize {
    body_len
        + headers
            .iter()
            .map(|(n, v)| n.len() + v.len() + 4)
            .sum::<usize>()
        + 256
}

/// Heap state behind the lock.
struct CacheInner {
    entries: HashMap<CacheKey, CacheEntry>,
    lru: VecDeque<CacheKey>,
    total_bytes: usize,
    max_bytes: usize,
}

impl CacheInner {
    fn touch(&mut self, key: &CacheKey) {
        if let Some(pos) = self.lru.iter().position(|k| k == key) {
            self.lru.remove(pos);
        }
        self.lru.push_back(key.clone());
    }

    fn remove_key(&mut self, key: &CacheKey) {
        if let Some(pos) = self.lru.iter().position(|k| k == key) {
            self.lru.remove(pos);
        }
        if let Some(entry) = self.entries.remove(key) {
            self.total_bytes = self
                .total_bytes
                .saturating_sub(entry_size(&entry.headers, entry.body.len()));
        }
    }

    fn evict(&mut self) {
        while self.total_bytes > self.max_bytes || self.entries.len() > MAX_ENTRIES {
            let Some(victim) = self.lru.pop_front() else {
                break;
            };
            self.remove_key(&victim);
        }
    }

    fn insert(&mut self, key: CacheKey, entry: CacheEntry) {
        self.remove_key(&key);
        self.total_bytes += entry_size(&entry.headers, entry.body.len());
        self.entries.insert(key.clone(), entry);
        self.touch(&key);
        self.evict();
    }
}

/// The bounded, partitioned, in-memory HTTP cache. Shared
/// behind an `Arc` by the client (and by one client's
/// streaming tees); every method locks briefly.
pub struct HttpCache {
    inner: Mutex<CacheInner>,
}

impl Default for HttpCache {
    fn default() -> Self {
        Self::new()
    }
}

impl HttpCache {
    /// An empty cache with the default byte budget
    /// ([`DEFAULT_CACHE_MAX_BYTES`]).
    #[must_use]
    pub fn new() -> Self {
        Self::with_max_bytes(DEFAULT_CACHE_MAX_BYTES)
    }

    /// An empty cache with a `max_bytes` total budget (`0`
    /// disables storing entirely).
    #[must_use]
    pub fn with_max_bytes(max_bytes: usize) -> Self {
        Self {
            inner: Mutex::new(CacheInner {
                entries: HashMap::new(),
                lru: VecDeque::new(),
                total_bytes: 0,
                max_bytes,
            }),
        }
    }

    /// The total byte budget.
    #[must_use]
    pub fn max_bytes(&self) -> usize {
        self.lock().max_bytes
    }

    /// Number of stored variants.
    #[must_use]
    pub fn len(&self) -> usize {
        self.lock().entries.len()
    }

    /// Whether the cache holds nothing.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Bytes currently charged against the budget.
    #[must_use]
    pub fn byte_len(&self) -> usize {
        self.lock().total_bytes
    }

    /// Drop every entry (e.g. a profile privacy wipe wired by
    /// the shell).
    pub fn clear(&self) {
        let mut inner = self.lock();
        inner.entries.clear();
        inner.lru.clear();
        inner.total_bytes = 0;
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, CacheInner> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Look up the best matching variant for this request.
    /// `Fresh` means servable now; `Stale` carries the entry
    /// (and its validators) for revalidation.
    pub(crate) fn lookup(
        &self,
        storage_key: &StorageKey,
        url: &str,
        request_headers: &[(String, String)],
        request_cc: &RequestCacheControl,
        now: SystemTime,
    ) -> CacheLookup {
        let mut inner = self.lock();
        let mut best: Option<(CacheKey, CacheEntry)> = None;
        for (key, entry) in &inner.entries {
            if key.storage_key != *storage_key || key.url != url {
                continue;
            }
            if !vary_matches(&entry.vary, request_headers) {
                continue;
            }
            let better = match &best {
                None => true,
                Some((_, current)) => entry.stored_at >= current.stored_at,
            };
            if better {
                best = Some((key.clone(), entry.clone()));
            }
        }
        let Some((key, entry)) = best else {
            return CacheLookup::Miss;
        };
        inner.touch(&key);
        if is_servable(&entry, request_cc, now) {
            CacheLookup::Fresh(key, entry)
        } else {
            CacheLookup::Stale(key, entry)
        }
    }

    /// Store a wire response if it is storable and fits.
    /// Returns whether it was stored. An existing variant
    /// with the same key is replaced.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn store(
        &self,
        storage_key: &StorageKey,
        url: &str,
        request_headers: &[(String, String)],
        status: u16,
        headers: &[(String, String)],
        body: &[u8],
        request_authorization: bool,
        request_no_store: bool,
        now: SystemTime,
    ) -> bool {
        if !response_storable(status, headers, request_authorization, request_no_store) {
            return false;
        }
        let size = entry_size(headers, body.len());
        let mut inner = self.lock();
        if size > inner.max_bytes {
            return false;
        }
        let mut vary: Vec<(String, String)> = vary_fields(headers)
            .into_iter()
            .map(|field| (field.clone(), request_header_value(request_headers, &field)))
            .collect();
        vary.sort();
        let (initial_age, expires_at) = freshness(status, headers, now);
        let cc = ResponseCacheControl::parse(headers);
        let entry = CacheEntry {
            status,
            headers: headers.to_vec(),
            body: body.to_vec(),
            stored_at: now,
            expires_at,
            initial_age,
            must_revalidate: cc.must_revalidate,
            no_cache: cc.no_cache,
            etag: header_last(headers, "etag"),
            last_modified: header_last(headers, "last-modified"),
            vary: vary.clone(),
        };
        let key = CacheKey {
            storage_key: storage_key.clone(),
            url: url.to_string(),
            vary,
        };
        inner.insert(key, entry);
        true
    }

    /// Fold a 304 response into `stale` (RFC 9111 §4.3.4)
    /// without touching the cache: stored headers are
    /// replaced by the 304's except hop-by-hop fields and
    /// `Content-Length`/`Content-Encoding` (the stored wire
    /// body does not change), freshness is recomputed from
    /// the merged headers at `now`, and the entry is
    /// re-keyed on the merged `Vary` fields valued from
    /// `request_headers` (the snapshot the conditional
    /// request rode on). Returns the new key and the
    /// refreshed entry; [`Self::commit_after_304`] installs
    /// them once the caller has accepted the response, so a
    /// refused revalidation (CORS/COEP) leaves the stored
    /// entry untouched.
    pub(crate) fn merge_after_304(
        key: &CacheKey,
        stale: &CacheEntry,
        headers_304: &[(String, String)],
        request_headers: &[(String, String)],
        now: SystemTime,
    ) -> (CacheKey, CacheEntry) {
        let excluded = |name: &str| {
            matches!(
                name,
                "connection"
                    | "keep-alive"
                    | "proxy-authenticate"
                    | "proxy-authorization"
                    | "te"
                    | "trailer"
                    | "transfer-encoding"
                    | "upgrade"
                    | "content-length"
                    | "content-encoding"
            )
        };
        let replaced_names: Vec<String> = headers_304
            .iter()
            .map(|(n, _)| n.to_ascii_lowercase())
            .collect();
        // A 304 that omits `Date`/`Age` renews freshness from
        // its receipt time: keeping the stale entry's old
        // `Date` would recompute a large apparent age in
        // `freshness` and leave the renewed entry immediately
        // stale, so those two fields drop with the stale
        // copy when the 304 does not replace them.
        let carries = |name: &str| replaced_names.iter().any(|r| r == name);
        let mut merged: Vec<(String, String)> = stale
            .headers
            .iter()
            .filter(|(name, _)| {
                let lower = name.to_ascii_lowercase();
                (excluded(&lower) || !replaced_names.iter().any(|r| r == &lower))
                    && !(lower == "date" && !carries("date"))
                    && !(lower == "age" && !carries("age"))
            })
            .cloned()
            .collect();
        merged.extend(
            headers_304
                .iter()
                .filter(|(name, _)| !excluded(name))
                .cloned(),
        );
        let (initial_age, expires_at) = freshness(stale.status, &merged, now);
        let cc = ResponseCacheControl::parse(&merged);
        let etag = header_last(&merged, "etag");
        let last_modified = header_last(&merged, "last-modified");
        // Re-key on the merged Vary: a 304 may add, drop or
        // change the fields, and the values are this
        // request's (the conditional request matched the
        // stale variant under the old fields).
        let mut vary: Vec<(String, String)> = vary_fields(&merged)
            .into_iter()
            .map(|field| (field.clone(), request_header_value(request_headers, &field)))
            .collect();
        vary.sort();
        let refreshed = CacheEntry {
            status: stale.status,
            headers: merged,
            body: stale.body.clone(),
            stored_at: now,
            expires_at,
            initial_age,
            must_revalidate: cc.must_revalidate,
            no_cache: cc.no_cache,
            etag,
            last_modified,
            vary: vary.clone(),
        };
        let new_key = CacheKey {
            storage_key: key.storage_key.clone(),
            url: key.url.clone(),
            vary,
        };
        (new_key, refreshed)
    }

    /// Install a [`Self::merge_after_304`] result: the
    /// refreshed entry replaces the stale one under its new
    /// key, unless the merged headers say `no-store` or
    /// carry an unusable `Vary` (`*`/`Cookie`, refused by
    /// [`response_storable`] at store time), in which case
    /// the stale entry is dropped. A stale entry evicted in
    /// the meantime is not resurrected.
    pub(crate) fn commit_after_304(
        &self,
        old_key: &CacheKey,
        new_key: &CacheKey,
        refreshed: &CacheEntry,
    ) {
        let cc = ResponseCacheControl::parse(&refreshed.headers);
        let unusable_vary = vary_fields(&refreshed.headers)
            .iter()
            .any(|field| field == "*" || field == "cookie");
        let mut inner = self.lock();
        if cc.no_store || unusable_vary {
            inner.remove_key(old_key);
            if new_key != old_key {
                inner.remove_key(new_key);
            }
        } else if inner.entries.contains_key(old_key)
            && entry_size(&refreshed.headers, refreshed.body.len()) <= inner.max_bytes
        {
            if new_key != old_key {
                inner.remove_key(old_key);
            }
            inner.insert(new_key.clone(), refreshed.clone());
        }
    }
}

/// Whether any matching-variant entry may be served without
/// revalidation under these request directives (RFC 9111
/// §5.2): fresh and not `no-cache`, inside the request
/// `max-age`/`min-fresh`, or stale-but-allowed by `max-stale`
/// (never past `must-revalidate` or a `no-cache` response).
fn is_servable(entry: &CacheEntry, request_cc: &RequestCacheControl, now: SystemTime) -> bool {
    if entry.no_cache || request_cc.no_cache {
        return false;
    }
    if let Some(max_age) = request_cc.max_age {
        if entry.age_at(now) > max_age {
            return false;
        }
    }
    if now >= entry.expires_at {
        // `max-stale` is ignored when the request carries
        // `max-age` (RFC 9111 §5.2.1).
        if let Some(max_stale) = request_cc.max_stale {
            if request_cc.max_age.is_some() {
                return false;
            }
            if entry.must_revalidate {
                return false;
            }
            let stale_for = now.duration_since(entry.expires_at).unwrap_or_default();
            return match max_stale {
                None => true,
                Some(bound) => stale_for <= bound,
            };
        }
        return false;
    }
    if let Some(min_fresh) = request_cc.min_fresh {
        let remaining = entry.expires_at.duration_since(now).unwrap_or_default();
        if remaining < min_fresh {
            return false;
        }
    }
    now < entry.expires_at
}

/// Whether `request_headers` selects `vary` (every stored
/// field/value pair equal — a missing header reads empty on
/// both sides).
fn vary_matches(vary: &[(String, String)], request_headers: &[(String, String)]) -> bool {
    vary.iter()
        .all(|(field, stored)| request_header_value(request_headers, field) == *stored)
}

/// Accumulates a streaming response's wire body for the
/// cache, then stores it on clean completion. Created only
/// when [`response_storable`] passed at header time (size is
/// rejudged at store); abandoned silently if the body
/// outgrows the cache budget mid-stream — a dropped or
/// truncated stream simply never calls [`Self::finish`].
pub(crate) struct PendingStore {
    cache: Arc<HttpCache>,
    storage_key: StorageKey,
    url: String,
    request_headers: Vec<(String, String)>,
    status: u16,
    headers: Vec<(String, String)>,
    received_at: SystemTime,
    request_authorization: bool,
    request_no_store: bool,
    body: Vec<u8>,
    abandoned: bool,
}

impl PendingStore {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        cache: Arc<HttpCache>,
        storage_key: StorageKey,
        url: String,
        request_headers: Vec<(String, String)>,
        status: u16,
        headers: Vec<(String, String)>,
        received_at: SystemTime,
        request_authorization: bool,
        request_no_store: bool,
    ) -> Self {
        Self {
            cache,
            storage_key,
            url,
            request_headers,
            status,
            headers,
            received_at,
            request_authorization,
            request_no_store,
            body: Vec::new(),
            abandoned: false,
        }
    }

    /// Tee one wire chunk. Past the budget the candidate is
    /// abandoned (bytes freed) rather than grown unboundedly.
    pub(crate) fn push(&mut self, chunk: &[u8]) {
        if self.abandoned {
            return;
        }
        if self.body.len() + chunk.len() > self.cache.max_bytes() {
            self.abandoned = true;
            self.body.clear();
            self.body.shrink_to_fit();
            return;
        }
        self.body.extend_from_slice(chunk);
    }

    /// Store the completed wire response (the store path
    /// rejudges storability and size).
    pub(crate) fn finish(self) {
        if self.abandoned {
            return;
        }
        self.cache.store(
            &self.storage_key,
            &self.url,
            &self.request_headers,
            self.status,
            &self.headers,
            &self.body,
            self.request_authorization,
            self.request_no_store,
            self.received_at,
        );
    }
}

/// Parse an HTTP-date (RFC 9110 §5.6.7): IMF-fixdate, the
/// obsolete RFC 850 form, and `asctime`. Weekday names are
/// ignored (recipients may accept a wrong weekday); the
/// calendar fields are validated. Two-digit years follow the
/// RFC rule (00–69 → 2000s, 70–99 → 1900s).
#[must_use]
pub fn parse_http_date(value: &str) -> Option<SystemTime> {
    let text = value.trim();
    if text.is_empty() {
        return None;
    }
    let (day, month, year, hour, minute, second) = if let Some((_, rest)) = text.split_once(',') {
        // IMF-fixdate or RFC 850: fields after the weekday.
        let tokens: Vec<&str> = rest.split_whitespace().collect();
        if tokens.len() < 3 {
            return None;
        }
        let (day, month_name, year_raw) = match tokens[0].split_once('-') {
            // RFC 850 packs the fields as `06-Nov-94`.
            Some((d, rest)) => match rest.split_once('-') {
                Some((m, y)) => (d, m, y),
                None => return None,
            },
            None => (tokens[0], tokens[1], tokens[2]),
        };
        let hms = tokens.iter().find(|t| t.contains(':'))?;
        let (d, mo, y) = (
            day.parse::<u32>().ok()?,
            month_number(month_name)?,
            parse_year(year_raw)?,
        );
        let (h, mi, s) = parse_hms(hms)?;
        (d, mo, y, h, mi, s)
    } else {
        // asctime: `Sun Nov  6 08:49:37 1994`.
        let tokens: Vec<&str> = text.split_whitespace().collect();
        if tokens.len() != 5 {
            return None;
        }
        let (h, mi, s) = parse_hms(tokens[3])?;
        (
            tokens[2].parse::<u32>().ok()?,
            month_number(tokens[1])?,
            tokens[4].parse::<u32>().ok()?,
            h,
            mi,
            s,
        )
    };
    if hour > 23 || minute > 59 || second > 60 || !valid_day(year, month, day) {
        return None;
    }
    let days = days_from_civil(year, month, day);
    let secs = days * 86400 + i64::from(hour) * 3600 + i64::from(minute) * 60 + i64::from(second);
    if secs >= 0 {
        SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(secs as u64))
    } else {
        SystemTime::UNIX_EPOCH.checked_sub(Duration::from_secs((-secs) as u64))
    }
}

fn parse_year(raw: &str) -> Option<u32> {
    let year: u32 = raw.trim().parse().ok()?;
    match raw.trim().len() {
        2 => Some(if year < 70 { 2000 + year } else { 1900 + year }),
        4 => Some(year),
        _ => None,
    }
}

fn parse_hms(token: &str) -> Option<(u32, u32, u32)> {
    let mut parts = token.split(':');
    let h = parts.next()?.parse().ok()?;
    let m = parts.next()?.parse().ok()?;
    let s = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((h, m, s))
}

fn month_number(name: &str) -> Option<u32> {
    let lower = name.trim().to_ascii_lowercase();
    // `get`, not indexing: a non-ASCII month token (`óóv`)
    // must read as `None`, never panic on a char boundary.
    match lower.get(..3) {
        Some("jan") => Some(1),
        Some("feb") => Some(2),
        Some("mar") => Some(3),
        Some("apr") => Some(4),
        Some("may") => Some(5),
        Some("jun") => Some(6),
        Some("jul") => Some(7),
        Some("aug") => Some(8),
        Some("sep") => Some(9),
        Some("oct") => Some(10),
        Some("nov") => Some(11),
        Some("dec") => Some(12),
        _ => None,
    }
}

fn is_leap_year(year: u32) -> bool {
    (year.is_multiple_of(4) && !year.is_multiple_of(100)) || year.is_multiple_of(400)
}

fn valid_day(year: u32, month: u32, day: u32) -> bool {
    let max = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(year) {
                29
            } else {
                28
            }
        }
        _ => return false,
    };
    (1..=max).contains(&day)
}

/// Days since 1970-01-01 for a proleptic Gregorian date
/// (Howard Hinnant's civil-from-days inverse).
fn days_from_civil(year: u32, month: u32, day: u32) -> i64 {
    let mut y = i64::from(year);
    if month <= 2 {
        y -= 1;
    }
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = if month > 2 {
        i64::from(month - 3)
    } else {
        i64::from(month + 9)
    };
    let doy = (153 * mp + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::UNIX_EPOCH;

    fn at(secs: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(secs)
    }

    fn headers(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(n, v)| (n.to_string(), v.to_string()))
            .collect()
    }

    fn fp(host: &str) -> StorageKey {
        StorageKey::first_party(spiral_context::Origin::parse(host).expect("origin parses"))
    }

    #[test]
    fn http_date_parses_all_three_formats() {
        // The RFC 9110 §5.6.7 example instant.
        let expected = at(784_111_777);
        assert_eq!(
            parse_http_date("Sun, 06 Nov 1994 08:49:37 GMT"),
            Some(expected)
        );
        assert_eq!(
            parse_http_date("Sunday, 06-Nov-94 08:49:37 GMT"),
            Some(expected)
        );
        assert_eq!(parse_http_date("Sun Nov  6 08:49:37 1994"), Some(expected));
        // Two-digit years: 24 -> 2024, 94 -> 1994 (checked
        // above); 70 -> 1970.
        let y70 = parse_http_date("Wed, 01 Jan 70 00:00:00 GMT").expect("parses");
        assert_eq!(y70, UNIX_EPOCH);
        // Garbage and impossible fields are rejected.
        assert_eq!(parse_http_date(""), None);
        assert_eq!(parse_http_date("not a date"), None);
        assert_eq!(parse_http_date("Sun, 99 Nov 1994 08:49:37 GMT"), None);
        assert_eq!(parse_http_date("Sun, 06 Foo 1994 08:49:37 GMT"), None);
        assert_eq!(parse_http_date("Sun, 06 Nov 1994 25:49:37 GMT"), None);
        assert_eq!(parse_http_date("Sun, 31 Feb 1994 08:49:37 GMT"), None);
        assert_eq!(parse_http_date("Sun, 29 Feb 1994 08:49:37 GMT"), None);
        assert!(parse_http_date("Sun, 29 Feb 2000 08:49:37 GMT").is_some());
        // Non-ASCII month tokens must reject, never panic on
        // a char boundary (review round).
        assert_eq!(parse_http_date("Sun, 06 óóv 1994 08:49:37 GMT"), None);
        assert_eq!(parse_http_date("Sun óóv 6 08:49:37 1994"), None);
        assert_eq!(
            parse_http_date("éé, 06 Nov 1994 08:49:37 GMT"),
            Some(expected)
        );
    }

    #[test]
    fn cache_control_directives_parse() {
        let req = parse_request_cache_control(&headers(&[(
            "cache-control",
            "no-cache, max-age=60, min-fresh=5, max-stale=30",
        )]));
        assert!(req.no_cache);
        assert_eq!(req.max_age, Some(Duration::from_secs(60)));
        assert_eq!(req.min_fresh, Some(Duration::from_secs(5)));
        assert_eq!(req.max_stale, Some(Some(Duration::from_secs(30))));
        let req = parse_request_cache_control(&headers(&[("cache-control", "max-stale")]));
        assert_eq!(req.max_stale, Some(None));
        // An unparseable bounded value is ignored, never
        // read as unbounded `max-stale`.
        let req = parse_request_cache_control(&headers(&[("cache-control", "max-stale=abc")]));
        assert_eq!(req.max_stale, None);
        let req = parse_request_cache_control(&headers(&[(
            "cache-control",
            "only-if-cached, quoted=\"a,b\"",
        )]));
        assert!(req.only_if_cached);
        assert_eq!(req.max_age, None);
    }

    #[test]
    fn store_and_fresh_lookup_within_max_age() {
        let cache = HttpCache::new();
        let sk = fp("http://127.0.0.1:8000/page");
        let now = at(1_700_000_000);
        assert!(cache.store(
            &sk,
            "http://127.0.0.1:8000/page",
            &[],
            200,
            &headers(&[("cache-control", "max-age=60")]),
            b"body",
            false,
            false,
            now,
        ));
        let req_cc = RequestCacheControl::default();
        match cache.lookup(
            &sk,
            "http://127.0.0.1:8000/page",
            &[],
            &req_cc,
            now + Duration::from_secs(30),
        ) {
            CacheLookup::Fresh(_, entry) => assert_eq!(entry.body, b"body"),
            other => panic!("expected fresh, got {other:?}"),
        }
        match cache.lookup(
            &sk,
            "http://127.0.0.1:8000/page",
            &[],
            &req_cc,
            now + Duration::from_secs(61),
        ) {
            CacheLookup::Stale(_, entry) => assert_eq!(entry.status, 200),
            other => panic!("expected stale, got {other:?}"),
        }
    }

    #[test]
    fn no_store_and_non_cacheable_are_never_stored() {
        let cache = HttpCache::new();
        let sk = fp("http://a.test/");
        let now = at(1_700_000_000);
        let cc = RequestCacheControl::default();
        // Response no-store.
        assert!(!cache.store(
            &sk,
            "http://a.test/1",
            &[],
            200,
            &headers(&[("cache-control", "no-store, max-age=60")]),
            b"x",
            false,
            false,
            now
        ));
        // Request no-store.
        assert!(!cache.store(
            &sk,
            "http://a.test/2",
            &[],
            200,
            &headers(&[("cache-control", "max-age=60")]),
            b"x",
            false,
            true,
            now
        ));
        // 500 without explicit freshness.
        assert!(!cache.store(
            &sk,
            "http://a.test/3",
            &[],
            500,
            &headers(&[]),
            b"x",
            false,
            false,
            now
        ));
        // 500 with explicit freshness stores.
        assert!(cache.store(
            &sk,
            "http://a.test/4",
            &[],
            500,
            &headers(&[("cache-control", "max-age=60")]),
            b"x",
            false,
            false,
            now
        ));
        // 206 never stores, explicit freshness notwithstanding.
        assert!(!cache.store(
            &sk,
            "http://a.test/5",
            &[],
            206,
            &headers(&[("cache-control", "max-age=60")]),
            b"x",
            false,
            false,
            now
        ));
        // Vary: * never stores.
        assert!(!cache.store(
            &sk,
            "http://a.test/6",
            &[],
            200,
            &headers(&[("vary", "*"), ("cache-control", "max-age=60")]),
            b"x",
            false,
            false,
            now
        ));
        // Vary: Cookie never stores (the snapshot cannot see
        // the jar header — see `response_storable`).
        assert!(!cache.store(
            &sk,
            "http://a.test/7",
            &[],
            200,
            &headers(&[("vary", "Cookie"), ("cache-control", "max-age=60")]),
            b"x",
            false,
            false,
            now
        ));
        // A standalone 304 is never a representation, even
        // with explicit freshness: it may only fold into a
        // stale entry, never serve an ordinary GET later.
        assert!(!cache.store(
            &sk,
            "http://a.test/8",
            &[],
            304,
            &headers(&[("cache-control", "max-age=60"), ("etag", "\"v1\"")]),
            b"",
            false,
            false,
            now
        ));
        // Redirects carrying a Location are fetched live,
        // never stored — default-cacheable 301 included,
        // and explicitly fresh 302 likewise.
        assert!(!cache.store(
            &sk,
            "http://a.test/9",
            &[],
            301,
            &headers(&[("location", "/new"), ("cache-control", "max-age=60")]),
            b"",
            false,
            false,
            now
        ));
        assert!(!cache.store(
            &sk,
            "http://a.test/10",
            &[],
            302,
            &headers(&[("location", "/new"), ("cache-control", "max-age=60")]),
            b"",
            false,
            false,
            now
        ));
        // A redirect status without a Location is a final
        // response and stores normally.
        assert!(cache.store(
            &sk,
            "http://a.test/11",
            &[],
            301,
            &headers(&[("cache-control", "max-age=60")]),
            b"x",
            false,
            false,
            now
        ));
        for path in ["1", "2", "3", "5", "6", "7", "8", "9", "10"] {
            let url = format!("http://a.test/{path}");
            assert!(
                matches!(cache.lookup(&sk, &url, &[], &cc, now), CacheLookup::Miss),
                "{url} must miss"
            );
        }
        assert!(matches!(
            cache.lookup(&sk, "http://a.test/4", &[], &cc, now),
            CacheLookup::Fresh(..)
        ));
        assert!(matches!(
            cache.lookup(&sk, "http://a.test/11", &[], &cc, now),
            CacheLookup::Fresh(..)
        ));
    }

    #[test]
    fn expires_and_heuristic_freshness() {
        let cache = HttpCache::new();
        let sk = fp("http://a.test/");
        // Stored at the RFC example instant; Expires 60s later.
        let now = at(784_111_777);
        assert!(cache.store(
            &sk,
            "http://a.test/e",
            &[],
            200,
            &headers(&[
                ("date", "Sun, 06 Nov 1994 08:49:37 GMT"),
                ("expires", "Sun, 06 Nov 1994 08:50:37 GMT"),
            ]),
            b"e",
            false,
            false,
            now,
        ));
        let cc = RequestCacheControl::default();
        assert!(matches!(
            cache.lookup(
                &sk,
                "http://a.test/e",
                &[],
                &cc,
                now + Duration::from_secs(30)
            ),
            CacheLookup::Fresh(..)
        ));
        assert!(matches!(
            cache.lookup(
                &sk,
                "http://a.test/e",
                &[],
                &cc,
                now + Duration::from_secs(61)
            ),
            CacheLookup::Stale(..)
        ));

        // Heuristic: Date is 1000s after Last-Modified, so
        // the lifetime is 100s.
        let base = at(1_700_001_000);
        assert!(cache.store(
            &sk,
            "http://a.test/h",
            &[],
            200,
            &headers(&[
                ("date", "Tue, 14 Nov 2023 22:30:00 GMT"),
                ("last-modified", "Tue, 14 Nov 2023 22:13:20 GMT"),
            ]),
            b"h",
            false,
            false,
            base,
        ));
        assert!(matches!(
            cache.lookup(
                &sk,
                "http://a.test/h",
                &[],
                &cc,
                base + Duration::from_secs(50)
            ),
            CacheLookup::Fresh(..)
        ));
        assert!(matches!(
            cache.lookup(
                &sk,
                "http://a.test/h",
                &[],
                &cc,
                base + Duration::from_secs(101)
            ),
            CacheLookup::Stale(..)
        ));

        // Present-but-invalid `Expires` is already expired
        // (RFC 9111 §5.3): no heuristic fall-through from
        // the Last-Modified below, for either the `0` idiom
        // or garbage.
        for (path, expires) in [("z", "0"), ("g", "not a date")] {
            let url = format!("http://a.test/{path}");
            assert!(cache.store(
                &sk,
                &url,
                &[],
                200,
                &headers(&[
                    ("date", "Tue, 14 Nov 2023 22:30:00 GMT"),
                    ("last-modified", "Tue, 14 Nov 2023 22:13:20 GMT"),
                    ("expires", expires),
                ]),
                b"z",
                false,
                false,
                base,
            ));
            assert!(
                matches!(
                    cache.lookup(&sk, &url, &[], &cc, base),
                    CacheLookup::Stale(..)
                ),
                "Expires: {expires:?} must already be expired"
            );
        }
        // An invalid `Expires` is not explicit freshness
        // for a non-default-cacheable status; a valid one
        // is.
        assert!(!cache.store(
            &sk,
            "http://a.test/z5",
            &[],
            500,
            &headers(&[("expires", "0")]),
            b"z",
            false,
            false,
            base,
        ));
        assert!(cache.store(
            &sk,
            "http://a.test/v5",
            &[],
            500,
            &headers(&[("expires", "Tue, 14 Nov 2023 22:31:00 GMT")]),
            b"v",
            false,
            false,
            base,
        ));

        // A far-future `Expires` is clamped to
        // `MAX_FRESHNESS`, like directive deltas.
        assert!(cache.store(
            &sk,
            "http://a.test/far",
            &[],
            200,
            &headers(&[
                ("date", "Tue, 14 Nov 2023 22:13:20 GMT"),
                ("expires", "Fri, 01 Jan 9999 00:00:00 GMT"),
            ]),
            b"f",
            false,
            false,
            base,
        ));
        assert!(matches!(
            cache.lookup(
                &sk,
                "http://a.test/far",
                &[],
                &cc,
                base + MAX_FRESHNESS + Duration::from_secs(86_400)
            ),
            CacheLookup::Stale(..)
        ));
    }

    #[test]
    fn age_header_shortens_freshness() {
        let cache = HttpCache::new();
        let sk = fp("http://a.test/");
        let now = at(1_700_000_000);
        assert!(cache.store(
            &sk,
            "http://a.test/a",
            &[],
            200,
            &headers(&[("cache-control", "max-age=60"), ("age", "50")]),
            b"a",
            false,
            false,
            now,
        ));
        let cc = RequestCacheControl::default();
        assert!(matches!(
            cache.lookup(
                &sk,
                "http://a.test/a",
                &[],
                &cc,
                now + Duration::from_secs(5)
            ),
            CacheLookup::Fresh(..)
        ));
        match cache.lookup(
            &sk,
            "http://a.test/a",
            &[],
            &cc,
            now + Duration::from_secs(11),
        ) {
            CacheLookup::Stale(_, entry) => {
                assert_eq!(
                    entry.age_at(now + Duration::from_secs(11)),
                    Duration::from_secs(61)
                );
            }
            other => panic!("expected stale, got {other:?}"),
        }
    }

    #[test]
    fn etag_and_last_modified_ride_the_stale_entry() {
        let cache = HttpCache::new();
        let sk = fp("http://a.test/");
        let now = at(1_700_000_000);
        assert!(cache.store(
            &sk,
            "http://a.test/v",
            &[],
            200,
            &headers(&[
                ("cache-control", "max-age=0"),
                ("etag", "\"v1\""),
                ("last-modified", "Tue, 14 Nov 2023 22:13:20 GMT"),
            ]),
            b"v",
            false,
            false,
            now,
        ));
        let cc = RequestCacheControl::default();
        match cache.lookup(
            &sk,
            "http://a.test/v",
            &[],
            &cc,
            now + Duration::from_millis(1),
        ) {
            CacheLookup::Stale(_, entry) => {
                assert_eq!(entry.etag.as_deref(), Some("\"v1\""));
                assert_eq!(
                    entry.last_modified.as_deref(),
                    Some("Tue, 14 Nov 2023 22:13:20 GMT")
                );
            }
            other => panic!("expected stale, got {other:?}"),
        }
    }

    #[test]
    fn vary_selects_variants_and_partitions_isolate() {
        let cache = HttpCache::new();
        let now = at(1_700_000_000);
        let cc = RequestCacheControl::default();
        let en = headers(&[("accept-language", "en")]);
        let fr = headers(&[("accept-language", "fr")]);
        let resp_headers = headers(&[("cache-control", "max-age=60"), ("vary", "Accept-Language")]);
        let first = fp("http://a.test/page");
        assert!(cache.store(
            &first,
            "http://a.test/page",
            &en,
            200,
            &resp_headers,
            b"en",
            false,
            false,
            now
        ));
        assert!(cache.store(
            &first,
            "http://a.test/page",
            &fr,
            200,
            &resp_headers,
            b"fr",
            false,
            false,
            now
        ));
        assert_eq!(cache.len(), 2);
        match cache.lookup(&first, "http://a.test/page", &en, &cc, now) {
            CacheLookup::Fresh(_, e) => assert_eq!(e.body, b"en"),
            other => panic!("expected en fresh, got {other:?}"),
        }
        match cache.lookup(&first, "http://a.test/page", &fr, &cc, now) {
            CacheLookup::Fresh(_, e) => assert_eq!(e.body, b"fr"),
            other => panic!("expected fr fresh, got {other:?}"),
        }
        // A request without the header matches neither variant.
        assert!(matches!(
            cache.lookup(&first, "http://a.test/page", &[], &cc, now),
            CacheLookup::Miss
        ));
        // The same URL under a partitioned key is invisible.
        let partitioned = StorageKey::partitioned(
            spiral_context::Origin::parse("http://a.test/page").unwrap(),
            spiral_context::Origin::parse("http://other.test/").unwrap(),
        );
        assert!(matches!(
            cache.lookup(&partitioned, "http://a.test/page", &en, &cc, now),
            CacheLookup::Miss
        ));
    }

    #[test]
    fn authorization_responses_need_public_or_must_revalidate() {
        let cache = HttpCache::new();
        let sk = fp("http://a.test/");
        let now = at(1_700_000_000);
        assert!(!cache.store(
            &sk,
            "http://a.test/1",
            &[],
            200,
            &headers(&[("cache-control", "max-age=60")]),
            b"x",
            true,
            false,
            now
        ));
        assert!(cache.store(
            &sk,
            "http://a.test/2",
            &[],
            200,
            &headers(&[("cache-control", "public, max-age=60")]),
            b"x",
            true,
            false,
            now
        ));
        assert!(cache.store(
            &sk,
            "http://a.test/3",
            &[],
            200,
            &headers(&[("cache-control", "must-revalidate, max-age=60")]),
            b"x",
            true,
            false,
            now
        ));
    }

    #[test]
    fn request_directives_gate_freshness() {
        let cache = HttpCache::new();
        let sk = fp("http://a.test/");
        let now = at(1_700_000_000);
        assert!(cache.store(
            &sk,
            "http://a.test/r",
            &[],
            200,
            &headers(&[("cache-control", "max-age=60")]),
            b"r",
            false,
            false,
            now
        ));
        let at30 = now + Duration::from_secs(30);
        // Request no-cache forces revalidation.
        let cc = parse_request_cache_control(&headers(&[("cache-control", "no-cache")]));
        assert!(matches!(
            cache.lookup(&sk, "http://a.test/r", &[], &cc, at30),
            CacheLookup::Stale(..)
        ));
        // Request max-age=10 is already exceeded at +30s.
        let cc = parse_request_cache_control(&headers(&[("cache-control", "max-age=10")]));
        assert!(matches!(
            cache.lookup(&sk, "http://a.test/r", &[], &cc, at30),
            CacheLookup::Stale(..)
        ));
        // min-fresh=40 cannot be met with 30s remaining.
        let cc = parse_request_cache_control(&headers(&[("cache-control", "min-fresh=40")]));
        assert!(matches!(
            cache.lookup(&sk, "http://a.test/r", &[], &cc, at30),
            CacheLookup::Stale(..)
        ));

        // max-stale serves a stale entry, unless must-revalidate.
        let at90 = now + Duration::from_secs(90);
        let cc = parse_request_cache_control(&headers(&[("cache-control", "max-stale=60")]));
        assert!(matches!(
            cache.lookup(&sk, "http://a.test/r", &[], &cc, at90),
            CacheLookup::Fresh(..)
        ));
        let cc = parse_request_cache_control(&headers(&[("cache-control", "max-stale=10")]));
        assert!(matches!(
            cache.lookup(&sk, "http://a.test/r", &[], &cc, at90),
            CacheLookup::Stale(..)
        ));
        assert!(cache.store(
            &sk,
            "http://a.test/mr",
            &[],
            200,
            &headers(&[("cache-control", "max-age=60, must-revalidate")]),
            b"m",
            false,
            false,
            now
        ));
        let cc = parse_request_cache_control(&headers(&[("cache-control", "max-stale")]));
        assert!(matches!(
            cache.lookup(&sk, "http://a.test/mr", &[], &cc, at90),
            CacheLookup::Stale(..)
        ));
    }

    #[test]
    fn no_cache_response_stores_but_never_serves_fresh() {
        let cache = HttpCache::new();
        let sk = fp("http://a.test/");
        let now = at(1_700_000_000);
        assert!(cache.store(
            &sk,
            "http://a.test/nc",
            &[],
            200,
            &headers(&[("cache-control", "no-cache, max-age=60"), ("etag", "\"n\"")]),
            b"n",
            false,
            false,
            now
        ));
        let cc = RequestCacheControl::default();
        assert!(matches!(
            cache.lookup(&sk, "http://a.test/nc", &[], &cc, now),
            CacheLookup::Stale(..)
        ));
    }

    #[test]
    fn merge_304_refreshes_headers_and_freshness() {
        let cache = HttpCache::new();
        let sk = fp("http://a.test/");
        let now = at(1_700_000_000);
        assert!(cache.store(
            &sk,
            "http://a.test/m",
            &[],
            200,
            &headers(&[
                ("cache-control", "max-age=0"),
                ("etag", "\"m1\""),
                ("x-old", "1"),
                ("content-length", "4"),
            ]),
            b"body",
            false,
            false,
            now,
        ));
        let cc = RequestCacheControl::default();
        let (entry_key, stale) = match cache.lookup(
            &sk,
            "http://a.test/m",
            &[],
            &cc,
            now + Duration::from_millis(1),
        ) {
            CacheLookup::Stale(k, e) => (k, e),
            other => panic!("expected stale, got {other:?}"),
        };
        let later = now + Duration::from_secs(3600);
        let (merged_key, refreshed) = HttpCache::merge_after_304(
            &entry_key,
            &stale,
            &headers(&[
                ("cache-control", "max-age=60"),
                ("x-old", "2"),
                ("x-new", "yes"),
                ("content-length", "999"),
                ("etag", "\"m1\""),
            ]),
            &[],
            later,
        );
        cache.commit_after_304(&entry_key, &merged_key, &refreshed);
        assert_eq!(refreshed.body, b"body");
        assert_eq!(
            header_last(&refreshed.headers, "x-old").as_deref(),
            Some("2")
        );
        assert_eq!(
            header_last(&refreshed.headers, "x-new").as_deref(),
            Some("yes")
        );
        // The 304's Content-Length is not merged (RFC 9111
        // §4.3.4); the stored representation's stands.
        assert_eq!(
            header_last(&refreshed.headers, "content-length").as_deref(),
            Some("4")
        );
        assert!(matches!(
            cache.lookup(
                &sk,
                "http://a.test/m",
                &[],
                &cc,
                later + Duration::from_secs(30)
            ),
            CacheLookup::Fresh(..)
        ));
        assert!(matches!(
            cache.lookup(
                &sk,
                "http://a.test/m",
                &[],
                &cc,
                later + Duration::from_secs(61)
            ),
            CacheLookup::Stale(..)
        ));
    }

    #[test]
    fn merge_304_without_a_date_renews_from_receipt_time() {
        let cache = HttpCache::new();
        let sk = fp("http://a.test/");
        let now = at(1_700_000_000);
        assert!(cache.store(
            &sk,
            "http://a.test/d",
            &[],
            200,
            &headers(&[
                ("date", "Tue, 14 Nov 2023 22:13:20 GMT"),
                ("cache-control", "max-age=0"),
                ("etag", "\"d1\""),
            ]),
            b"d-body",
            false,
            false,
            now,
        ));
        let cc = RequestCacheControl::default();
        let (entry_key, stale) = match cache.lookup(
            &sk,
            "http://a.test/d",
            &[],
            &cc,
            now + Duration::from_secs(3600),
        ) {
            CacheLookup::Stale(k, e) => (k, e),
            other => panic!("expected stale, got {other:?}"),
        };
        // The 304 omits Date: the stale entry's hour-old
        // Date must not leave the renewed entry immediately
        // stale under its new 60s lifetime.
        let later = now + Duration::from_secs(3600);
        let (new_key, refreshed) = HttpCache::merge_after_304(
            &entry_key,
            &stale,
            &headers(&[("cache-control", "max-age=60"), ("etag", "\"d1\"")]),
            &[],
            later,
        );
        cache.commit_after_304(&entry_key, &new_key, &refreshed);
        assert!(matches!(
            cache.lookup(
                &sk,
                "http://a.test/d",
                &[],
                &cc,
                later + Duration::from_secs(30)
            ),
            CacheLookup::Fresh(..)
        ));
        assert!(matches!(
            cache.lookup(
                &sk,
                "http://a.test/d",
                &[],
                &cc,
                later + Duration::from_secs(61)
            ),
            CacheLookup::Stale(..)
        ));
    }

    #[test]
    fn merge_304_rekeys_on_the_merged_vary_and_commit_is_deferred() {
        let cache = HttpCache::new();
        let sk = fp("http://a.test/");
        let now = at(1_700_000_000);
        let en = headers(&[("accept-language", "en"), ("user-agent", "AgentOne")]);
        assert!(cache.store(
            &sk,
            "http://a.test/v",
            &en,
            200,
            &headers(&[
                ("cache-control", "max-age=0"),
                ("etag", "\"v1\""),
                ("vary", "Accept-Language"),
            ]),
            b"v-body",
            false,
            false,
            now,
        ));
        let cc = RequestCacheControl::default();
        let (entry_key, stale) = match cache.lookup(
            &sk,
            "http://a.test/v",
            &en,
            &cc,
            now + Duration::from_millis(1),
        ) {
            CacheLookup::Stale(k, e) => (k, e),
            other => panic!("expected stale, got {other:?}"),
        };
        let later = now + Duration::from_secs(10);
        // The 304 widens Vary to User-Agent too.
        let headers_304 = headers(&[
            ("cache-control", "max-age=60"),
            ("vary", "Accept-Language, User-Agent"),
            ("etag", "\"v1\""),
        ]);
        let (new_key, refreshed) =
            HttpCache::merge_after_304(&entry_key, &stale, &headers_304, &en, later);
        assert_eq!(
            refreshed.vary,
            vec![
                ("accept-language".to_string(), "en".to_string()),
                ("user-agent".to_string(), "AgentOne".to_string()),
            ]
        );
        // Merge alone must not mutate the cache: the stale
        // entry still sits there for a refused revalidation
        // to fall back on.
        assert!(matches!(
            cache.lookup(&sk, "http://a.test/v", &en, &cc, later),
            CacheLookup::Stale(..)
        ));
        cache.commit_after_304(&entry_key, &new_key, &refreshed);
        // Committed: the widened Vary now selects.
        assert!(matches!(
            cache.lookup(&sk, "http://a.test/v", &en, &cc, later),
            CacheLookup::Fresh(..)
        ));
        let other_ua = headers(&[("accept-language", "en"), ("user-agent", "AgentTwo")]);
        assert!(matches!(
            cache.lookup(&sk, "http://a.test/v", &other_ua, &cc, later),
            CacheLookup::Miss
        ));

        // A 304 answering `Vary: *` evicts instead of storing.
        let (star_key, star_stale) = match cache.lookup(
            &sk,
            "http://a.test/v",
            &en,
            &cc,
            later + Duration::from_secs(61),
        ) {
            CacheLookup::Stale(k, e) => (k, e),
            other => panic!("expected stale again, got {other:?}"),
        };
        let (star_new_key, refreshed) = HttpCache::merge_after_304(
            &star_key,
            &star_stale,
            &headers(&[("cache-control", "max-age=60"), ("vary", "*")]),
            &en,
            later + Duration::from_secs(62),
        );
        cache.commit_after_304(&star_key, &star_new_key, &refreshed);
        assert_eq!(refreshed.body, b"v-body", "served once from the merge");
        assert!(matches!(
            cache.lookup(
                &sk,
                "http://a.test/v",
                &en,
                &cc,
                later + Duration::from_secs(62)
            ),
            CacheLookup::Miss
        ));
    }

    #[test]
    fn lru_eviction_by_bytes_and_entry_cap() {
        // Budget fits roughly two small entries (body +
        // header overhead charged per entry).
        let probe = HttpCache::new();
        let sk = fp("http://a.test/");
        let now = at(1_700_000_000);
        let resp = headers(&[("cache-control", "max-age=60")]);
        assert!(probe.store(
            &sk,
            "http://a.test/0",
            &[],
            200,
            &resp,
            b"0123456789",
            false,
            false,
            now
        ));
        let one = probe.byte_len();
        let cache = HttpCache::with_max_bytes(one * 2 + 10);
        let cc = RequestCacheControl::default();
        for i in 0..3 {
            let url = format!("http://a.test/{i}");
            assert!(cache.store(
                &sk,
                &url,
                &[],
                200,
                &resp,
                b"0123456789",
                false,
                false,
                now + Duration::from_secs(i)
            ));
        }
        assert_eq!(cache.len(), 2);
        assert!(cache.byte_len() <= cache.max_bytes());
        assert!(matches!(
            cache.lookup(&sk, "http://a.test/0", &[], &cc, now),
            CacheLookup::Miss
        ));
        assert!(matches!(
            cache.lookup(&sk, "http://a.test/2", &[], &cc, now),
            CacheLookup::Fresh(..)
        ));
        // Touching /1 makes it most-recent; storing /3 then
        // evicts /2.
        assert!(matches!(
            cache.lookup(&sk, "http://a.test/1", &[], &cc, now),
            CacheLookup::Fresh(..)
        ));
        assert!(cache.store(
            &sk,
            "http://a.test/3",
            &[],
            200,
            &resp,
            b"0123456789",
            false,
            false,
            now + Duration::from_secs(9)
        ));
        assert!(matches!(
            cache.lookup(&sk, "http://a.test/2", &[], &cc, now),
            CacheLookup::Miss
        ));
        // An entry bigger than the whole budget never stores.
        let big = vec![b'x'; cache.max_bytes() + 1];
        assert!(!cache.store(
            &sk,
            "http://a.test/big",
            &[],
            200,
            &resp,
            &big,
            false,
            false,
            now
        ));
        cache.clear();
        assert!(cache.is_empty());
        assert_eq!(cache.byte_len(), 0);
    }

    #[test]
    fn pending_store_tees_and_abandons_past_budget() {
        let cache = Arc::new(HttpCache::with_max_bytes(1024));
        let sk = fp("http://a.test/");
        let now = at(1_700_000_000);
        let mut pending = PendingStore::new(
            Arc::clone(&cache),
            sk.clone(),
            "http://a.test/p".to_string(),
            Vec::new(),
            200,
            headers(&[("cache-control", "max-age=60")]),
            now,
            false,
            false,
        );
        pending.push(b"hello ");
        pending.push(b"world");
        pending.finish();
        let cc = RequestCacheControl::default();
        match cache.lookup(&sk, "http://a.test/p", &[], &cc, now) {
            CacheLookup::Fresh(_, e) => assert_eq!(e.body, b"hello world"),
            other => panic!("expected fresh, got {other:?}"),
        }
        // Oversize stream: abandoned, freeing the buffer.
        let mut pending = PendingStore::new(
            Arc::clone(&cache),
            sk.clone(),
            "http://a.test/big".to_string(),
            Vec::new(),
            200,
            headers(&[("cache-control", "max-age=60")]),
            now,
            false,
            false,
        );
        pending.push(&vec![b'x'; 2048]);
        pending.finish();
        assert!(matches!(
            cache.lookup(&sk, "http://a.test/big", &[], &cc, now),
            CacheLookup::Miss
        ));
    }
}
