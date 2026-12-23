//! The cookie jar: RFC 6265bis storage and sending, partitioned
//! by [`StorageKey`].
//!
//! Partitioning follows the shared storage identity from
//! `spiral-context` (M2-09): a first-party key scopes cookies to
//! an origin alone, while a partitioned key additionally scopes
//! them to the embedding top-level site, so the same third-party
//! origin has unrelated cookie state under unrelated sites.
//! CHIPS partitioned cookies (the `Partitioned` attribute, which
//! requires `Secure`) live only in partitioned keys; unpartitioned
//! cookies presented in a partitioned (third-party) context are
//! rejected, matching modern third-party-cookie blocking.
//!
//! Sending rules implemented here:
//!
//! - `Domain` suffix matching with host-only cookies, and the
//!   RFC 6265 §5.1.4 default-path computation + path match.
//! - `Secure` cookies are stored only over secure transport
//!   (`https`/`wss`, or http to a loopback host) and sent only
//!   over secure transport. The `__Secure-`/`__Host-` prefixes
//!   are enforced at store time.
//! - `SameSite=Strict` sends only same-site; `Lax` (and the
//!   absent-attribute default) sends same-site, top-level
//!   cross-site GETs, and — for two minutes after storage —
//!   top-level cross-site POSTs (Lax-Allow-Unsafe); `None`
//!   requires `Secure` and sends everywhere.
//! - `HttpOnly` cookies are sent on the wire but never appear in
//!   script-visible listings ([`CookieJar::script_visible`]).
//! - `Max-Age` beats `Expires`; all three HTTP-date formats
//!   (IMF-fixdate, RFC 850, asctime) parse; an already-expired
//!   cookie deletes its stored twin instead of being kept.
//!
//! Site computation (registrable domain via the public suffix
//! list, [`crate::psl`]) landed in M3-07: the same-site test
//! reduces both hosts with the list, and a `Domain=` attribute
//! naming a public suffix is refused at store time. Callers
//! still supply the top-level site for partitioning (the
//! client reduces it with [`crate::psl::site_for_origin`]
//! before constructing the `StorageKey`). A per-partition cap
//! of 180 cookies (the RFC 6265bis recommendation) bounds
//! growth, oldest first.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use spiral_context::{Origin, StorageKey};
use spiral_core::Url;
use spiral_net::egress_policy::is_loopback_host_name;

/// Maximum cookies kept per storage partition (RFC 6265bis
/// recommends 180); the oldest are evicted first.
const MAX_PER_PARTITION: usize = 180;

/// Lax-Allow-Unsafe window: a `Lax` cookie stored within this
/// long is still sent on a cross-site top-level POST.
const LAX_POST_ALLOWANCE: Duration = Duration::from_secs(120);

/// `SameSite` attribute value of a cookie.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SameSite {
    /// Sent only on same-site requests.
    Strict,
    /// Sent same-site and on top-level cross-site GETs (plus the
    /// two-minute Lax-Allow-Unsafe POST window).
    Lax,
    /// Sent everywhere; requires `Secure`.
    None,
    /// Attribute absent (or unrecognised): modern default is
    /// `Lax` behaviour.
    Default,
}

impl SameSite {
    /// Parse a `SameSite` attribute value, case-insensitively.
    /// Returns `None` for an unrecognised value.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "strict" => Some(Self::Strict),
            "lax" => Some(Self::Lax),
            "none" => Some(Self::None),
            _ => None,
        }
    }
}

/// One stored cookie.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cookie {
    name: String,
    value: String,
    domain: String,
    host_only: bool,
    path: String,
    secure: bool,
    http_only: bool,
    same_site: SameSite,
    partitioned: bool,
    expires: Option<SystemTime>,
    created: SystemTime,
    partition: String,
}

impl Cookie {
    /// The cookie name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The cookie value.
    #[must_use]
    pub fn value(&self) -> &str {
        &self.value
    }

    /// The domain the cookie is scoped to.
    #[must_use]
    pub fn domain(&self) -> &str {
        &self.domain
    }

    /// Whether the cookie is host-only (no `Domain` attribute).
    #[must_use]
    pub fn is_host_only(&self) -> bool {
        self.host_only
    }

    /// The cookie path.
    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }

    /// Whether the `Secure` attribute is set.
    #[must_use]
    pub fn is_secure(&self) -> bool {
        self.secure
    }

    /// Whether the `HttpOnly` attribute is set (script-invisible).
    #[must_use]
    pub fn is_http_only(&self) -> bool {
        self.http_only
    }

    /// The cookie's `SameSite` mode.
    #[must_use]
    pub fn same_site(&self) -> SameSite {
        self.same_site
    }

    /// Whether this is a CHIPS partitioned cookie.
    #[must_use]
    pub fn is_partitioned(&self) -> bool {
        self.partitioned
    }

    /// When the cookie expires; `None` for a session cookie.
    #[must_use]
    pub fn expires_at(&self) -> Option<SystemTime> {
        self.expires
    }

    /// The serialised storage partition the cookie lives in.
    #[must_use]
    pub fn partition(&self) -> &str {
        &self.partition
    }
}

/// Why a `Set-Cookie` header was refused. Refusals are returned
/// to the caller for logging; a refused cookie never enters the
/// jar and never aborts the surrounding response handling.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CookieReject {
    /// The header did not contain a usable `name=value` pair.
    Malformed,
    /// The `Domain` attribute does not cover the request host.
    DomainMismatch,
    /// The `Domain` attribute is itself a public suffix
    /// (`github.io`, `co.uk`, …): no registrable domain may set
    /// a cookie scoped to the whole suffix (M3-07, RFC 6265bis).
    PublicSuffixDomain,
    /// A `Secure` cookie arrived over insecure transport (or an
    /// insecure origin), or `SameSite=None`/`Partitioned` was
    /// used without `Secure`.
    SecureRequired,
    /// A `Partitioned` cookie arrived in a first-party context.
    PartitionedRequiresPartition,
    /// An unpartitioned cookie arrived in a partitioned
    /// (third-party) context.
    ThirdPartyUnpartitionedBlocked,
    /// A `__Host-`/`__Secure-` prefixed name broke its prefix
    /// contract.
    PrefixViolation,
}

impl std::fmt::Display for CookieReject {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let text = match self {
            Self::Malformed => "malformed Set-Cookie header",
            Self::DomainMismatch => "cookie Domain does not cover the request host",
            Self::PublicSuffixDomain => "cookie Domain is a public suffix",
            Self::SecureRequired => "cookie requires Secure on a secure transport",
            Self::PartitionedRequiresPartition => {
                "Partitioned cookie outside a partitioned context"
            }
            Self::ThirdPartyUnpartitionedBlocked => "unpartitioned cookie in a third-party context",
            Self::PrefixViolation => "cookie name prefix contract violated",
        };
        f.write_str(text)
    }
}

impl std::error::Error for CookieReject {}

/// The request a cookie is being stored from or sent to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestInfo {
    scheme: String,
    host: String,
    path: String,
    secure_transport: bool,
}

impl RequestInfo {
    /// Build from parts. `secure_transport` is true for
    /// `https`/`wss` (see [`RequestInfo::from_url`] for loopback
    /// http handling).
    #[must_use]
    pub fn new(
        scheme: impl Into<String>,
        host: impl Into<String>,
        path: impl Into<String>,
        secure_transport: bool,
    ) -> Self {
        Self {
            scheme: scheme.into().to_ascii_lowercase(),
            host: normalise_host(&host.into()),
            path: path.into(),
            secure_transport,
        }
    }

    /// Build from a parsed URL. Transport counts as secure for
    /// `https`/`wss`, and also for http to a loopback host
    /// (potentially-trustworthy origin semantics: `Secure`
    /// cookies for localhost development must work).
    #[must_use]
    pub fn from_url(url: &Url) -> Self {
        let host = normalise_host(&url.host_str().unwrap_or_default());
        let secure_transport =
            matches!(url.scheme(), "https" | "wss") || is_loopback_host_name(&host);
        Self {
            scheme: url.scheme().to_string(),
            host,
            path: url.path(),
            secure_transport,
        }
    }

    /// The request scheme.
    #[must_use]
    pub fn scheme(&self) -> &str {
        &self.scheme
    }

    /// The request host (lowercased, unbracketed).
    #[must_use]
    pub fn host(&self) -> &str {
        &self.host
    }

    /// The request path.
    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }

    /// Whether the transport counts as secure for cookies.
    #[must_use]
    pub fn is_secure_transport(&self) -> bool {
        self.secure_transport
    }
}

/// Sending context for SameSite decisions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SendContext {
    /// The request is same-site with the top-level site.
    pub same_site: bool,
    /// The request is a top-level navigation/fetch.
    pub top_level: bool,
    /// The request method is GET.
    pub method_is_get: bool,
}

impl SendContext {
    /// A same-site request (e.g. first-party fetch).
    #[must_use]
    pub fn same_site() -> Self {
        Self {
            same_site: true,
            top_level: true,
            method_is_get: true,
        }
    }

    /// A cross-site subresource request with the given method.
    #[must_use]
    pub fn cross_site_subresource(method_is_get: bool) -> Self {
        Self {
            same_site: false,
            top_level: false,
            method_is_get,
        }
    }

    /// A cross-site top-level request with the given method.
    #[must_use]
    pub fn cross_site_top_level(method_is_get: bool) -> Self {
        Self {
            same_site: false,
            top_level: true,
            method_is_get,
        }
    }
}

/// The jar-internal partition identity for a storage key
/// (M3-56): first-party cookies are scoped by SITE
/// (scheme + registrable domain), not by full origin, so a
/// `Domain=` cookie set on one host/port of a site is sent
/// across the site's hosts and ports as RFC 6265 requires
/// (per-cookie domain/host-only rules still apply on top);
/// partitioned (CHIPS) cookies reduce both components to
/// sites the same way. Persisted snapshots already carry
/// this normalised form in their partition field.
fn cookie_partition(key: &StorageKey) -> String {
    let origin_site = crate::psl::site_for_origin(key.origin());
    match key.top_site() {
        None => origin_site.serialise(),
        Some(top_site) => format!("{}|{}", origin_site.serialise(), top_site.serialise()),
    }
}

/// The cookie jar: every partition's cookies in insertion order.
#[derive(Debug, Clone, Default)]
pub struct CookieJar {
    cookies: Vec<Cookie>,
}

/// Where a [`Client`](crate::Client) gets its cookies from
/// and puts `Set-Cookie` values (M3-56, ADR 0046). The
/// default is a plain in-process [`CookieJar`]
/// ([`LocalCookieStore`]); the browser process can share
/// one jar across renderer processes by installing a
/// store that mediates through the broker, so the jar
/// itself never lives in a renderer. Methods are boxed
/// futures because the production implementation talks to
/// another process; local implementations complete
/// immediately.
///
/// `now` is supplied by the caller (the client's clock
/// reading for the hop) so implementations stay testable
/// without a clock dependency.
pub trait CookieStore: Send + Sync {
    /// The `Cookie` header value for one request, or empty
    /// when no cookie may be sent (also on any store-side
    /// failure: sending no cookies is the fail-closed
    /// outcome everywhere this is used).
    fn cookie_header<'a>(
        &'a self,
        url: &'a str,
        request: &'a RequestInfo,
        key: &'a StorageKey,
        context: SendContext,
        now: SystemTime,
    ) -> Pin<Box<dyn Future<Output = String> + Send + 'a>>;

    /// Store one response's `Set-Cookie` values, returning
    /// the rejects for logging (mirrors
    /// [`CookieJar::store_response_cookies`]).
    fn store_response_cookies<'a>(
        &'a self,
        url: &'a str,
        headers: &'a [String],
        request: &'a RequestInfo,
        key: &'a StorageKey,
        now: SystemTime,
    ) -> Pin<Box<dyn Future<Output = Vec<CookieReject>> + Send + 'a>>;

    /// Number of stored cookies, where the backend can
    /// answer locally (the default local store). Remote
    /// mediation may not know without a round-trip and
    /// reports the default `0`.
    fn len(&self) -> usize {
        0
    }

    /// Whether the store holds no cookies (local backends
    /// answer from [`CookieStore::len`]).
    fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Drop every stored cookie, where the backend can do
    /// so locally (default: no-op for remote mediation —
    /// clearing is a browser-side act, never a renderer's).
    fn clear(&self) {}
}

/// The default [`CookieStore`]: a [`CookieJar`] behind a
/// mutex in this process (every pre-M3-56 client behaved
/// exactly this way).
#[derive(Debug, Clone)]
pub struct LocalCookieStore {
    jar: Arc<std::sync::Mutex<CookieJar>>,
}

impl LocalCookieStore {
    /// A store wrapping `jar` (shared ownership: clones of
    /// the `Arc` elsewhere see the same jar).
    #[must_use]
    pub fn new(jar: CookieJar) -> Self {
        Self {
            jar: Arc::new(std::sync::Mutex::new(jar)),
        }
    }

    /// The shared jar handle, for callers that snapshot
    /// or inspect the same jar this store serves from.
    #[must_use]
    pub fn jar(&self) -> Arc<std::sync::Mutex<CookieJar>> {
        Arc::clone(&self.jar)
    }
}

impl CookieStore for LocalCookieStore {
    fn cookie_header<'a>(
        &'a self,
        _url: &'a str,
        request: &'a RequestInfo,
        key: &'a StorageKey,
        context: SendContext,
        now: SystemTime,
    ) -> Pin<Box<dyn Future<Output = String> + Send + 'a>> {
        let jar = Arc::clone(&self.jar);
        Box::pin(async move {
            jar.lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .cookie_header(request, key, context, now)
        })
    }

    fn store_response_cookies<'a>(
        &'a self,
        _url: &'a str,
        headers: &'a [String],
        request: &'a RequestInfo,
        key: &'a StorageKey,
        now: SystemTime,
    ) -> Pin<Box<dyn Future<Output = Vec<CookieReject>> + Send + 'a>> {
        let jar = Arc::clone(&self.jar);
        Box::pin(async move {
            jar.lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .store_response_cookies(headers, request, key, now)
        })
    }

    fn len(&self) -> usize {
        self.jar
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len()
    }

    fn clear(&self) {
        self.jar
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
    }
}

impl CookieJar {
    /// An empty jar.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of stored cookies (including expired-not-yet-purged
    /// ones; call [`CookieJar::clear_expired`] or any send to
    /// purge).
    #[must_use]
    pub fn len(&self) -> usize {
        self.cookies.len()
    }

    /// Whether the jar holds no cookies.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.cookies.is_empty()
    }

    /// Drop every cookie expired at `now`.
    pub fn clear_expired(&mut self, now: SystemTime) {
        self.cookies
            .retain(|c| c.expires.is_none_or(|exp| exp > now));
    }

    /// Drop every stored cookie (all partitions).
    pub fn clear(&mut self) {
        self.cookies.clear();
    }

    /// Serialise the jar for persistence (M3-56, ADR 0046):
    /// a small versioned binary format — magic, cookie
    /// count, then per cookie length-prefixed UTF-8 fields
    /// (name, value, domain, path, partition), a flags byte
    /// (host-only/secure/HttpOnly/partitioned), a SameSite
    /// discriminant byte, and expiry/creation as
    /// (seconds since the Unix epoch, nanoseconds), with
    /// expiry seconds `-1` for session cookies. The caller
    /// decides where the bytes live (the browser profile's
    /// `cookies.postcard`, written atomically).
    #[must_use]
    pub fn snapshot(&self) -> Vec<u8> {
        fn put_str(out: &mut Vec<u8>, value: &str) {
            out.extend_from_slice(&(value.len() as u32).to_le_bytes());
            out.extend_from_slice(value.as_bytes());
        }
        fn put_time(out: &mut Vec<u8>, time: SystemTime) {
            let since_epoch = time
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap_or_default();
            out.extend_from_slice(&(since_epoch.as_secs() as i64).to_le_bytes());
            out.extend_from_slice(&since_epoch.subsec_nanos().to_le_bytes());
        }
        let mut out = Vec::with_capacity(64 + self.cookies.len() * 64);
        out.extend_from_slice(b"SPCK1");
        out.extend_from_slice(&(self.cookies.len() as u32).to_le_bytes());
        for cookie in &self.cookies {
            put_str(&mut out, &cookie.name);
            put_str(&mut out, &cookie.value);
            put_str(&mut out, &cookie.domain);
            put_str(&mut out, &cookie.path);
            put_str(&mut out, &cookie.partition);
            let mut flags = 0u8;
            if cookie.host_only {
                flags |= 1;
            }
            if cookie.secure {
                flags |= 2;
            }
            if cookie.http_only {
                flags |= 4;
            }
            if cookie.partitioned {
                flags |= 8;
            }
            out.push(flags);
            out.push(match cookie.same_site {
                SameSite::Strict => 0,
                SameSite::Lax => 1,
                SameSite::None => 2,
                SameSite::Default => 3,
            });
            match cookie.expires {
                Some(expires) => put_time(&mut out, expires),
                None => {
                    out.extend_from_slice(&(-1i64).to_le_bytes());
                    out.extend_from_slice(&0u32.to_le_bytes());
                }
            }
            put_time(&mut out, cookie.created);
        }
        out
    }

    /// Restore a jar from [`CookieJar::snapshot`] bytes.
    /// Trailing bytes, truncated fields, absurd counts and
    /// invalid UTF-8 are all errors (the caller discards
    /// the snapshot and starts empty, as with history).
    ///
    /// # Errors
    ///
    /// Returns [`spiral_core::Error::Parse`] on any malformed
    /// input.
    pub fn restore_snapshot(bytes: &[u8]) -> Result<Self, spiral_core::Error> {
        fn bad(detail: &str) -> spiral_core::Error {
            spiral_core::Error::Parse(format!("cookie snapshot: {detail}"))
        }
        struct Reader<'a> {
            bytes: &'a [u8],
            pos: usize,
        }
        impl Reader<'_> {
            fn take(&mut self, count: usize) -> Result<&[u8], spiral_core::Error> {
                let end = self
                    .pos
                    .checked_add(count)
                    .filter(|end| *end <= self.bytes.len())
                    .ok_or_else(|| bad("truncated"))?;
                let slice = &self.bytes[self.pos..end];
                self.pos = end;
                Ok(slice)
            }
            fn u32(&mut self) -> Result<u32, spiral_core::Error> {
                Ok(u32::from_le_bytes(
                    self.take(4)?.try_into().expect("4 bytes"),
                ))
            }
            fn i64(&mut self) -> Result<i64, spiral_core::Error> {
                Ok(i64::from_le_bytes(
                    self.take(8)?.try_into().expect("8 bytes"),
                ))
            }
            fn byte(&mut self) -> Result<u8, spiral_core::Error> {
                Ok(self.take(1)?[0])
            }
            fn string(&mut self) -> Result<String, spiral_core::Error> {
                let len = self.u32()? as usize;
                if len > 1_000_000 {
                    return Err(bad("field too long"));
                }
                let raw = self.take(len)?;
                String::from_utf8(raw.to_vec()).map_err(|_| bad("invalid UTF-8"))
            }
            fn time(&mut self) -> Result<SystemTime, spiral_core::Error> {
                let secs = self.i64()?;
                let nanos = self.u32()?;
                // Bound well inside every platform's SystemTime
                // range (9999-12-31): a crafted snapshot must
                // discard, never overflow the epoch addition
                // (Windows FILETIME range is far narrower than
                // i64 seconds).
                const MAX_SNAPSHOT_SECS: i64 = 253_402_300_799;
                if !(0..=MAX_SNAPSHOT_SECS).contains(&secs) || nanos >= 1_000_000_000 {
                    return Err(bad("invalid timestamp"));
                }
                Ok(SystemTime::UNIX_EPOCH + Duration::new(secs as u64, nanos))
            }
        }
        let mut reader = Reader { bytes, pos: 0 };
        if reader.take(5)? != b"SPCK1" {
            return Err(bad("bad magic"));
        }
        let count = reader.u32()?;
        if count > 100_000 {
            return Err(bad("cookie count too large"));
        }
        let mut cookies = Vec::with_capacity(count as usize);
        for _ in 0..count {
            let name = reader.string()?;
            let value = reader.string()?;
            let domain = reader.string()?;
            let path = reader.string()?;
            let partition = reader.string()?;
            let flags = reader.byte()?;
            let same_site = match reader.byte()? {
                0 => SameSite::Strict,
                1 => SameSite::Lax,
                2 => SameSite::None,
                3 => SameSite::Default,
                _ => return Err(bad("invalid SameSite discriminant")),
            };
            let expires_secs = reader.i64()?;
            let expires = if expires_secs < 0 {
                let _nanos = reader.u32()?;
                None
            } else if expires_secs > 253_402_300_799 {
                return Err(bad("expiry timestamp out of range"));
            } else {
                let nanos = reader.u32()?;
                if nanos >= 1_000_000_000 {
                    return Err(bad("invalid expiry nanoseconds"));
                }
                Some(SystemTime::UNIX_EPOCH + Duration::new(expires_secs as u64, nanos))
            };
            let created = reader.time()?;
            cookies.push(Cookie {
                name,
                value,
                domain,
                host_only: flags & 1 != 0,
                path,
                secure: flags & 2 != 0,
                http_only: flags & 4 != 0,
                partitioned: flags & 8 != 0,
                same_site,
                expires,
                created,
                partition,
            });
        }
        if reader.pos != bytes.len() {
            return Err(bad("trailing bytes"));
        }
        Ok(Self { cookies })
    }

    /// Store one `Set-Cookie` header value received on `request`
    /// within partition `key`.
    ///
    /// Replacement follows RFC 6265: an existing cookie with the
    /// same (partition, name, domain, path) is replaced, keeping
    /// its original creation time. Storing an already-expired
    /// cookie deletes the stored twin and is `Ok`.
    ///
    /// # Errors
    ///
    /// Returns [`CookieReject`] when the cookie must not be
    /// stored; the jar is unchanged in that case.
    pub fn set_from_header(
        &mut self,
        header: &str,
        request: &RequestInfo,
        key: &StorageKey,
        now: SystemTime,
    ) -> Result<(), CookieReject> {
        let parsed = parse_set_cookie(header, request, key, now)?;
        let partition = cookie_partition(key);
        // Replacement keeps the original creation time (RFC
        // 6265bis store step), which the Lax-Allow-Unsafe window
        // and send ordering depend on.
        let prior_created = self
            .cookies
            .iter()
            .find(|c| {
                c.partition == partition
                    && c.name == parsed.name
                    && c.domain == parsed.domain
                    && c.path == parsed.path
            })
            .map(|c| c.created);
        self.cookies.retain(|c| {
            !(c.partition == partition
                && c.name == parsed.name
                && c.domain == parsed.domain
                && c.path == parsed.path)
        });
        match parsed.expires {
            Some(exp) if exp <= now => Ok(()),
            expires => {
                let mut cookie = parsed;
                cookie.expires = expires;
                cookie.created = prior_created.unwrap_or(cookie.created);
                cookie.partition = partition.clone();
                self.cookies.push(cookie);
                self.evict_overflow(&partition);
                Ok(())
            }
        }
    }

    /// Store every `Set-Cookie` value from a response, returning
    /// how many were accepted. Rejections are returned alongside
    /// for logging by the caller (the network client logs them at
    /// debug level; they are a normal server misbehaviour, not a
    /// request failure).
    #[must_use]
    pub fn store_response_cookies(
        &mut self,
        headers: &[String],
        request: &RequestInfo,
        key: &StorageKey,
        now: SystemTime,
    ) -> Vec<CookieReject> {
        let mut rejected = Vec::new();
        for header in headers {
            if let Err(reason) = self.set_from_header(header, request, key, now) {
                rejected.push(reason);
            }
        }
        rejected
    }

    /// The `Cookie` header value for a request in partition
    /// `key`, or an empty string when no cookie may be sent.
    /// Expired cookies are purged first.
    #[must_use]
    pub fn cookie_header(
        &mut self,
        request: &RequestInfo,
        key: &StorageKey,
        context: SendContext,
        now: SystemTime,
    ) -> String {
        self.clear_expired(now);
        let partition = cookie_partition(key);
        let mut matched: Vec<&Cookie> = self
            .cookies
            .iter()
            .filter(|c| {
                c.partition == partition
                    && domain_matches(c, &request.host)
                    && path_matches(&c.path, &request.path)
                    && (!c.secure || request.secure_transport)
                    && (!c.partitioned || key.is_partitioned())
                    && same_site_allows(c, context, now)
            })
            .collect();
        // RFC 6265bis ordering: longer paths first, then earlier
        // creation. Stable sort keeps insertion order within a
        // path length.
        matched.sort_by(|a, b| {
            b.path
                .len()
                .cmp(&a.path.len())
                .then_with(|| a.created.cmp(&b.created))
        });
        matched
            .iter()
            .map(|c| format!("{}={}", c.name, c.value))
            .collect::<Vec<_>>()
            .join("; ")
    }

    /// Cookies a script may see for this request/partition
    /// (`document.cookie` semantics): everything
    /// [`CookieJar::cookie_header`] would consider except
    /// `HttpOnly` cookies, which are excluded. Secure cookies
    /// require secure transport here too.
    #[must_use]
    pub fn script_visible(
        &mut self,
        request: &RequestInfo,
        key: &StorageKey,
        now: SystemTime,
    ) -> Vec<Cookie> {
        self.clear_expired(now);
        let partition = cookie_partition(key);
        self.cookies
            .iter()
            .filter(|c| {
                !c.http_only
                    && c.partition == partition
                    && domain_matches(c, &request.host)
                    && path_matches(&c.path, &request.path)
                    && (!c.secure || request.secure_transport)
            })
            .cloned()
            .collect()
    }

    /// Evict the oldest cookies of `partition` beyond the cap.
    fn evict_overflow(&mut self, partition: &str) {
        let mut in_partition: Vec<usize> = self
            .cookies
            .iter()
            .enumerate()
            .filter(|(_, c)| c.partition == partition)
            .map(|(i, _)| i)
            .collect();
        while in_partition.len() > MAX_PER_PARTITION {
            let oldest_position = in_partition.remove(0);
            self.cookies.remove(oldest_position);
            in_partition = in_partition.into_iter().map(|i| i - 1).collect();
        }
    }
}

/// Whether a request to `request_url` is same-site with the
/// embedding top-level `site`.
///
/// Both hosts are reduced to registrable domains under the
/// public suffix list (M3-07, [`crate::psl`]) before comparing
/// — so `a.github.io` is not same-site with a `github.io` site
/// input beyond its own registrable domain, while sub-domains
/// of one registrable domain are — and both schemes must be in
/// the same security class (secure `https`/`wss` vs plain
/// `http`/`ws`). IP-literal hosts compare by equality only.
/// The supplied `site` may be an unreduced embedding origin;
/// reduction here makes the answer independent of how reduced
/// the caller's input was.
#[must_use]
pub fn is_same_site(request_url: &Url, site: &Origin) -> bool {
    let request_host = normalise_host(&request_url.host_str().unwrap_or_default());
    let site_host = normalise_host(site.host());
    if request_host.is_empty() || site_host.is_empty() {
        return false;
    }
    if secure_class(request_url.scheme()) != secure_class(site.scheme()) {
        return false;
    }
    crate::psl::hosts_same_site(&request_host, &site_host)
}

/// True for the secure scheme class (`https`, `wss`).
fn secure_class(scheme: &str) -> bool {
    matches!(scheme, "https" | "wss")
}

/// Lowercase a host and strip IPv6 brackets / trailing dot.
fn normalise_host(host: &str) -> String {
    let host = host.trim();
    let host = host.strip_prefix('[').unwrap_or(host);
    let host = host.strip_suffix(']').unwrap_or(host);
    host.trim_end_matches('.').to_ascii_lowercase()
}

/// Whether `cookie` may be sent to `request_host`.
fn domain_matches(cookie: &Cookie, request_host: &str) -> bool {
    if cookie.host_only {
        request_host == cookie.domain
    } else {
        request_host == cookie.domain || request_host.ends_with(&format!(".{}", cookie.domain))
    }
}

/// RFC 6265 §5.1.4 path-match.
fn path_matches(cookie_path: &str, request_path: &str) -> bool {
    if request_path == cookie_path {
        return true;
    }
    if !request_path.starts_with(cookie_path) {
        return false;
    }
    if cookie_path.ends_with('/') {
        return true;
    }
    request_path.as_bytes().get(cookie_path.len()) == Some(&b'/')
}

/// The RFC 6265 §5.1.4 default path for a request path.
fn default_path(request_path: &str) -> String {
    if request_path.is_empty() || !request_path.starts_with('/') {
        return "/".to_string();
    }
    match request_path.rfind('/') {
        Some(0) | None => "/".to_string(),
        Some(idx) => request_path[..idx].to_string(),
    }
}

/// SameSite sending decision for one cookie.
fn same_site_allows(cookie: &Cookie, context: SendContext, now: SystemTime) -> bool {
    match cookie.same_site {
        SameSite::Strict => context.same_site,
        SameSite::None => true,
        // Explicit `Lax`: same-site, plus top-level cross-site
        // GETs. No POST allowance (critical-review round 2).
        SameSite::Lax => context.same_site || (context.top_level && context.method_is_get),
        // Lax-by-default (attribute absent): additionally the
        // two-minute Lax-Allow-Unsafe window for top-level
        // cross-site POSTs (RFC 6265bis §5.2 — the allowance
        // applies to defaulted cookies only, not explicit Lax).
        SameSite::Default => {
            context.same_site
                || (context.top_level
                    && (context.method_is_get
                        || now
                            .duration_since(cookie.created)
                            .is_ok_and(|age| age <= LAX_POST_ALLOWANCE)))
        }
    }
}

/// Parse and validate one `Set-Cookie` header. The returned
/// cookie has an empty `partition` (the jar stamps it) and
/// `created == now` (the jar substitutes the prior creation
/// time when replacing).
fn parse_set_cookie(
    header: &str,
    request: &RequestInfo,
    key: &StorageKey,
    now: SystemTime,
) -> Result<Cookie, CookieReject> {
    let mut segments = header.split(';');
    let first = segments.next().ok_or(CookieReject::Malformed)?;
    let (name, value) = first.split_once('=').ok_or(CookieReject::Malformed)?;
    let name = name.trim();
    let value = value.trim().trim_matches('"');
    if name.is_empty()
        || name
            .bytes()
            .any(|b| b <= b' ' || b == b'=' || b == b';' || b == 0x7f)
        || value.bytes().any(|b| b < b' ' || b == 0x7f)
    {
        return Err(CookieReject::Malformed);
    }

    let mut domain = request.host.clone();
    let mut host_only = true;
    let mut path: Option<String> = None;
    let mut secure = false;
    let mut http_only = false;
    let mut same_site = SameSite::Default;
    let mut partitioned = false;
    // Any non-empty `Domain=` attribute, for the `__Host-`
    // prefix contract (which forbids the attribute outright).
    let mut saw_domain_attr = false;
    let mut max_age: Option<i64> = None;
    let mut expires_attr: Option<SystemTime> = None;

    for segment in segments {
        let segment = segment.trim();
        if segment.is_empty() {
            continue;
        }
        let (attr_name, attr_value) = match segment.split_once('=') {
            Some((n, v)) => (n.trim().to_ascii_lowercase(), v.trim().to_string()),
            None => (segment.to_ascii_lowercase(), String::new()),
        };
        match attr_name.as_str() {
            "expires" => {
                if let Some(parsed) = parse_http_date(&attr_value) {
                    expires_attr = Some(parsed);
                }
            }
            "max-age" => {
                if let Ok(seconds) = attr_value.parse::<i64>() {
                    max_age = Some(seconds);
                }
            }
            "domain" => {
                let candidate = normalise_host(attr_value.trim_start_matches('.'));
                if !candidate.is_empty() {
                    // A Domain covering the request host (exact
                    // or suffix) is the only storable kind, and
                    // a *parent* Domain must not be a public
                    // suffix itself (M3-07): `Domain=github.io`
                    // from `a.github.io` would scope the cookie
                    // to every tenant of the suffix. When the
                    // attribute equals the request host the
                    // cookie is host-only instead of rejected
                    // (RFC 6265bis canonicalisation) — that is
                    // what keeps `Domain=localhost` on
                    // `localhost`, or `Domain=github.io` on
                    // `github.io` itself, working
                    // (critical-review round 2).
                    saw_domain_attr = true;
                    let suffix = format!(".{candidate}");
                    if request.host == candidate {
                        // Only a public-suffix host itself
                        // canonicalises to host-only (above);
                        // an ordinary registrable host keeps
                        // today's domain-cookie behaviour, so
                        // `Domain=example.com` from
                        // `example.com` still reaches
                        // `www.example.com` (round 3).
                        if !crate::psl::is_public_suffix(&candidate) {
                            domain = candidate;
                            host_only = false;
                        }
                    } else if request.host.ends_with(&suffix) {
                        if crate::psl::is_public_suffix(&candidate) {
                            return Err(CookieReject::PublicSuffixDomain);
                        }
                        domain = candidate;
                        host_only = false;
                    } else {
                        return Err(CookieReject::DomainMismatch);
                    }
                }
            }
            "path" => {
                if attr_value.starts_with('/') {
                    path = Some(attr_value);
                }
            }
            "secure" => secure = true,
            "httponly" => http_only = true,
            "partitioned" => partitioned = true,
            "samesite" => {
                same_site = SameSite::parse(&attr_value).unwrap_or(SameSite::Default);
            }
            _ => {}
        }
    }

    let expires = match max_age {
        Some(seconds) if seconds <= 0 => Some(now),
        Some(seconds) => now
            .checked_add(Duration::from_secs(seconds as u64))
            .or(expires_attr),
        None => expires_attr,
    };

    // Prefix contracts are checked before generic Secure rules
    // so a `__Host-` violation reports as what it is.
    let lower_name = name.to_ascii_lowercase();
    if lower_name.starts_with("__host-") {
        if !(secure
            && host_only
            && !saw_domain_attr
            && path.as_deref() == Some("/")
            && request.secure_transport)
        {
            return Err(CookieReject::PrefixViolation);
        }
    } else if lower_name.starts_with("__secure-") && !secure {
        return Err(CookieReject::PrefixViolation);
    }

    if secure && !request.secure_transport {
        return Err(CookieReject::SecureRequired);
    }
    if same_site == SameSite::None && !secure {
        return Err(CookieReject::SecureRequired);
    }
    if partitioned {
        if !secure {
            return Err(CookieReject::SecureRequired);
        }
        if !key.is_partitioned() {
            return Err(CookieReject::PartitionedRequiresPartition);
        }
    } else if key.is_partitioned() {
        return Err(CookieReject::ThirdPartyUnpartitionedBlocked);
    }

    Ok(Cookie {
        name: name.to_string(),
        value: value.to_string(),
        domain,
        host_only,
        path: path.unwrap_or_else(|| default_path(&request.path)),
        secure,
        http_only,
        same_site,
        partitioned,
        expires,
        created: now,
        partition: String::new(),
    })
}

/// Parse an HTTP-date in any of the three RFC 9110 formats
/// (IMF-fixdate, RFC 850, asctime).
///
/// Returns `None` for anything unparseable. Dates before the
/// Unix epoch clamp to the epoch (already expired for any real
/// caller).
#[must_use]
pub fn parse_http_date(text: &str) -> Option<SystemTime> {
    let parts = parse_http_date_parts(text)?;
    let days = days_from_civil(parts.year, parts.month, parts.day);
    let secs = days * 86_400 + parts.hour * 3_600 + parts.minute * 60 + parts.second;
    if secs <= 0 {
        return Some(SystemTime::UNIX_EPOCH);
    }
    SystemTime::UNIX_EPOCH
        .checked_add(Duration::from_secs(secs as u64))
        .or(Some(SystemTime::UNIX_EPOCH))
}

/// The fields of one parsed HTTP-date.
struct HttpDateParts {
    day: i64,
    month: i64,
    year: i64,
    hour: i64,
    minute: i64,
    second: i64,
}

fn parse_http_date_parts(text: &str) -> Option<HttpDateParts> {
    let months = [
        "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
    ];
    let text = text.trim();
    // Normalise the three shapes to [day, month, year, time]:
    //   IMF-fixdate: Sun, 06 Nov 1994 08:49:37 GMT
    //   RFC 850:     Sunday, 06-Nov-94 08:49:37 GMT
    //   asctime:     Sun Nov  6 08:49:37 1994
    let tokens: Vec<String> = text
        .replace([',', '-'], " ")
        .split_whitespace()
        .map(str::to_string)
        .collect();
    // Find the month token; the day may precede it (IMF/RFC850)
    // or follow the weekday (asctime).
    let month_index = tokens
        .iter()
        .position(|t| months.contains(&t.to_ascii_lowercase().as_str()))?;
    let month = (months
        .iter()
        .position(|m| *m == tokens[month_index].to_ascii_lowercase())
        .expect("month token found")
        + 1) as i64;
    let find_time = |toks: &[String]| -> Option<(i64, i64, i64)> {
        for tok in toks {
            if let Some((h, rest)) = tok.split_once(':') {
                if let Some((m, s)) = rest.split_once(':') {
                    if let (Ok(h), Ok(m), Ok(s)) =
                        (h.parse::<i64>(), m.parse::<i64>(), s.parse::<i64>())
                    {
                        if (0..24).contains(&h) && (0..60).contains(&m) && (0..61).contains(&s) {
                            return Some((h, m, s));
                        }
                    }
                }
            }
        }
        None
    };
    let time = find_time(&tokens)?;
    // Day sits immediately before the month (IMF-fixdate,
    // RFC 850) or immediately after it (asctime). Anything else
    // is not a date we accept.
    let day_token: Option<i64> = tokens
        .get(month_index.wrapping_sub(1))
        .and_then(|t| t.parse().ok())
        .or_else(|| tokens.get(month_index + 1).and_then(|t| t.parse().ok()));
    let day = day_token.filter(|d| (1..=31).contains(d))?;
    // The year is the remaining plausible 2- or 4-digit number
    // that is not the day or a time component. Prefer a 4-digit
    // token; fall back to a 2-digit RFC 850 year.
    let mut year: Option<i64> = None;
    for tok in &tokens {
        if let Ok(n) = tok.parse::<i64>() {
            if tok.len() == 4 && (1970..=9999).contains(&n) {
                year = Some(n);
                break;
            }
        }
    }
    if year.is_none() {
        for tok in &tokens {
            if let Ok(n) = tok.parse::<i64>() {
                if tok.len() == 2 && n != day {
                    year = Some(if n >= 70 { 1900 + n } else { 2000 + n });
                    break;
                }
            }
        }
    }
    let _ = month_index;
    let (hour, minute, second) = time;
    Some(HttpDateParts {
        day,
        month,
        year: year?,
        hour,
        minute,
        second,
    })
}

/// Days since 1970-01-01 for a civil date (Hinnant's algorithm).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let yoe = year - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000)
    }

    fn first_party(url: &str) -> StorageKey {
        StorageKey::first_party(Origin::parse(url).expect("origin"))
    }

    fn partitioned(origin_url: &str, top_url: &str) -> StorageKey {
        StorageKey::partitioned(
            Origin::parse(origin_url).expect("origin"),
            Origin::parse(top_url).expect("site"),
        )
    }

    fn req(url: &str) -> RequestInfo {
        RequestInfo::from_url(&Url::parse(url).expect("url"))
    }

    #[test]
    fn stores_and_sends_basic_cookie() {
        let mut jar = CookieJar::new();
        let key = first_party("https://example.com/");
        jar.set_from_header("sid=abc; Path=/", &req("https://example.com/"), &key, now())
            .expect("stored");
        assert_eq!(
            jar.cookie_header(
                &req("https://example.com/page"),
                &key,
                SendContext::same_site(),
                now()
            ),
            "sid=abc"
        );
    }

    #[test]
    fn malformed_headers_rejected() {
        let mut jar = CookieJar::new();
        let key = first_party("https://example.com/");
        for bad in ["no-equals", "=value", "bad name=x", ""] {
            assert_eq!(
                jar.set_from_header(bad, &req("https://example.com/"), &key, now()),
                Err(CookieReject::Malformed),
                "{bad:?}"
            );
        }
        assert!(jar.is_empty());
    }

    #[test]
    fn max_age_beats_expires_and_zero_deletes() {
        let mut jar = CookieJar::new();
        let key = first_party("https://example.com/");
        jar.set_from_header(
            "a=1; Expires=Sun, 06 Nov 1994 08:49:37 GMT; Max-Age=3600; Path=/",
            &req("https://example.com/"),
            &key,
            now(),
        )
        .unwrap();
        // Still alive an hour-ish later despite the 1994 Expires.
        let later = now() + Duration::from_secs(1800);
        assert_eq!(
            jar.cookie_header(
                &req("https://example.com/"),
                &key,
                SendContext::same_site(),
                later
            ),
            "a=1"
        );
        // Max-Age=0 deletes the stored twin.
        jar.set_from_header(
            "a=gone; Max-Age=0; Path=/",
            &req("https://example.com/"),
            &key,
            now(),
        )
        .unwrap();
        assert!(jar.is_empty());
    }

    #[test]
    fn domain_and_path_rules() {
        let mut jar = CookieJar::new();
        let key = first_party("https://sub.example.com/");
        // Domain covering the request host: sent to siblings.
        jar.set_from_header(
            "d=1; Domain=example.com; Path=/",
            &req("https://sub.example.com/"),
            &key,
            now(),
        )
        .unwrap();
        let sibling_key = first_party("https://other.example.com/");
        // The wide cookie lives in the sub partition, so read it
        // there against a sibling host name for the matcher:
        // store under the same key but query with sibling host.
        let sibling_req = RequestInfo::new("https", "other.example.com", "/", true);
        assert_eq!(
            jar.cookie_header(&sibling_req, &key, SendContext::same_site(), now()),
            "d=1"
        );
        let _ = sibling_key;
        // Domain not covering the setter is rejected.
        assert_eq!(
            jar.set_from_header(
                "x=1; Domain=unrelated.test; Path=/",
                &req("https://sub.example.com/"),
                &key,
                now()
            ),
            Err(CookieReject::DomainMismatch)
        );
        // Host-only cookie is not sent to the parent domain.
        let mut jar2 = CookieJar::new();
        jar2.set_from_header("h=1; Path=/", &req("https://sub.example.com/"), &key, now())
            .unwrap();
        let parent_req = RequestInfo::new("https", "example.com", "/", true);
        assert_eq!(
            jar2.cookie_header(&parent_req, &key, SendContext::same_site(), now()),
            ""
        );
        // Path match: /app cookie not sent to /other, sent to /app/x.
        let mut jar3 = CookieJar::new();
        jar3.set_from_header(
            "p=1; Path=/app",
            &req("https://example.com/app/page"),
            &first_party("https://example.com/"),
            now(),
        )
        .unwrap();
        let k = first_party("https://example.com/");
        assert_eq!(
            jar3.cookie_header(
                &req("https://example.com/other"),
                &k,
                SendContext::same_site(),
                now()
            ),
            ""
        );
        assert_eq!(
            jar3.cookie_header(
                &req("https://example.com/application"),
                &k,
                SendContext::same_site(),
                now()
            ),
            ""
        );
        assert_eq!(
            jar3.cookie_header(
                &req("https://example.com/app/x"),
                &k,
                SendContext::same_site(),
                now()
            ),
            "p=1"
        );
    }

    #[test]
    fn default_path_computation() {
        let mut jar = CookieJar::new();
        let key = first_party("https://example.com/");
        jar.set_from_header("a=1", &req("https://example.com/dir/page"), &key, now())
            .unwrap();
        assert_eq!(jar.cookies[0].path(), "/dir");
        assert_eq!(
            jar.cookie_header(
                &req("https://example.com/dir/other"),
                &key,
                SendContext::same_site(),
                now()
            ),
            "a=1"
        );
        assert_eq!(
            jar.cookie_header(
                &req("https://example.com/"),
                &key,
                SendContext::same_site(),
                now()
            ),
            ""
        );
    }

    #[test]
    fn secure_rules() {
        let mut jar = CookieJar::new();
        let key = first_party("http://example.com/");
        // Secure over plain http to a public host: rejected.
        assert_eq!(
            jar.set_from_header(
                "s=1; Secure; Path=/",
                &req("http://example.com/"),
                &key,
                now()
            ),
            Err(CookieReject::SecureRequired)
        );
        // Secure over https: stored, and not sent over http.
        let https_key = first_party("https://example.com/");
        jar.set_from_header(
            "s=1; Secure; Path=/",
            &req("https://example.com/"),
            &https_key,
            now(),
        )
        .unwrap();
        assert_eq!(
            jar.cookie_header(
                &req("https://example.com/"),
                &https_key,
                SendContext::same_site(),
                now()
            ),
            "s=1"
        );
        assert_eq!(
            jar.cookie_header(
                &req("http://example.com/"),
                &https_key,
                SendContext::same_site(),
                now()
            ),
            ""
        );
        // Loopback http is a secure transport (dev).
        let local_key = first_party("http://127.0.0.1:8080/");
        jar.set_from_header(
            "l=1; Secure; Path=/",
            &req("http://127.0.0.1:8080/"),
            &local_key,
            now(),
        )
        .unwrap();
    }

    #[test]
    fn same_site_matrix() {
        let t0 = now();
        let mut jar = CookieJar::new();
        let key = first_party("https://example.com/");
        jar.set_from_header(
            "strict=1; Path=/; SameSite=Strict",
            &req("https://example.com/"),
            &key,
            t0,
        )
        .unwrap();
        jar.set_from_header(
            "lax=1; Path=/; SameSite=Lax",
            &req("https://example.com/"),
            &key,
            t0,
        )
        .unwrap();
        jar.set_from_header("def=1; Path=/", &req("https://example.com/"), &key, t0)
            .unwrap();
        jar.set_from_header(
            "none=1; Path=/; SameSite=None; Secure",
            &req("https://example.com/"),
            &key,
            t0,
        )
        .unwrap();

        let cross_post = jar.cookie_header(
            &req("https://example.com/"),
            &key,
            SendContext::cross_site_top_level(false),
            t0 + Duration::from_secs(30),
        );
        // Within two minutes Lax-Allow-Unsafe sends only the
        // Lax-by-default cookie on a cross-site top-level POST
        // (RFC 6265bis §5.2: the allowance does not extend to
        // explicit `SameSite=Lax`); Strict and explicit Lax
        // stay behind.
        assert!(!cross_post.contains("lax=1"), "{cross_post}");
        assert!(cross_post.contains("def=1"), "{cross_post}");
        assert!(cross_post.contains("none=1"), "{cross_post}");
        assert!(!cross_post.contains("strict=1"), "{cross_post}");

        // After the allowance window, cross-site POST keeps only None.
        let late = jar.cookie_header(
            &req("https://example.com/"),
            &key,
            SendContext::cross_site_top_level(false),
            t0 + Duration::from_secs(3600),
        );
        assert_eq!(late, "none=1");

        // Cross-site GET top-level: Lax sends, Strict does not.
        let cross_get = jar.cookie_header(
            &req("https://example.com/"),
            &key,
            SendContext::cross_site_top_level(true),
            t0 + Duration::from_secs(3600),
        );
        assert!(
            cross_get.contains("lax=1") && !cross_get.contains("strict=1"),
            "{cross_get}"
        );

        // Cross-site subresource GET: only None sends.
        let sub = jar.cookie_header(
            &req("https://example.com/"),
            &key,
            SendContext::cross_site_subresource(true),
            t0,
        );
        assert_eq!(sub, "none=1");
    }

    #[test]
    fn same_site_none_requires_secure() {
        let mut jar = CookieJar::new();
        let key = first_party("https://example.com/");
        assert_eq!(
            jar.set_from_header(
                "n=1; Path=/; SameSite=None",
                &req("https://example.com/"),
                &key,
                now()
            ),
            Err(CookieReject::SecureRequired)
        );
    }

    #[test]
    fn http_only_hidden_from_script_but_sent() {
        let mut jar = CookieJar::new();
        let key = first_party("https://example.com/");
        jar.set_from_header("pub=1; Path=/", &req("https://example.com/"), &key, now())
            .unwrap();
        jar.set_from_header(
            "secret=2; Path=/; HttpOnly",
            &req("https://example.com/"),
            &key,
            now(),
        )
        .unwrap();
        let header = jar.cookie_header(
            &req("https://example.com/"),
            &key,
            SendContext::same_site(),
            now(),
        );
        assert!(
            header.contains("secret=2") && header.contains("pub=1"),
            "{header}"
        );
        let visible = jar.script_visible(&req("https://example.com/"), &key, now());
        assert_eq!(visible.len(), 1);
        assert_eq!(visible[0].name(), "pub");
        assert!(!visible[0].is_http_only());
    }

    #[test]
    fn partitioned_chips_isolation() {
        let t0 = now();
        let mut jar = CookieJar::new();
        let news = partitioned("https://tracker.example/", "https://news.example/");
        let blog = partitioned("https://tracker.example/", "https://blog.example/");
        let first = first_party("https://tracker.example/");

        // Partitioned + Secure in a partitioned context: stored.
        jar.set_from_header(
            "chip=1; Path=/; Secure; Partitioned; SameSite=None",
            &req("https://tracker.example/"),
            &news,
            t0,
        )
        .unwrap();
        // The same cookie without Partitioned in third-party context: blocked.
        assert_eq!(
            jar.set_from_header(
                "plain=1; Path=/",
                &req("https://tracker.example/"),
                &news,
                t0
            ),
            Err(CookieReject::ThirdPartyUnpartitionedBlocked)
        );
        // Partitioned in a first-party context: blocked.
        assert_eq!(
            jar.set_from_header(
                "chip2=1; Path=/; Secure; Partitioned",
                &req("https://tracker.example/"),
                &first,
                t0
            ),
            Err(CookieReject::PartitionedRequiresPartition)
        );
        // Partitioned without Secure: blocked.
        assert_eq!(
            jar.set_from_header(
                "chip3=1; Path=/; Partitioned",
                &req("https://tracker.example/"),
                &news,
                t0
            ),
            Err(CookieReject::SecureRequired)
        );

        // Sent only under its own partition.
        assert_eq!(
            jar.cookie_header(
                &req("https://tracker.example/"),
                &news,
                SendContext::cross_site_subresource(false),
                t0
            ),
            "chip=1"
        );
        assert_eq!(
            jar.cookie_header(
                &req("https://tracker.example/"),
                &blog,
                SendContext::cross_site_subresource(false),
                t0
            ),
            ""
        );
        assert_eq!(
            jar.cookie_header(
                &req("https://tracker.example/"),
                &first,
                SendContext::same_site(),
                t0
            ),
            ""
        );
    }

    #[test]
    fn name_prefix_contracts() {
        let mut jar = CookieJar::new();
        let key = first_party("https://example.com/");
        // __Host- needs Secure + no Domain + Path=/.
        assert_eq!(
            jar.set_from_header(
                "__Host-a=1; Path=/",
                &req("https://example.com/"),
                &key,
                now()
            ),
            Err(CookieReject::PrefixViolation)
        );
        assert_eq!(
            jar.set_from_header(
                "__Host-a=1; Secure; Path=/sub",
                &req("https://example.com/"),
                &key,
                now()
            ),
            Err(CookieReject::PrefixViolation)
        );
        jar.set_from_header(
            "__Host-a=1; Secure; Path=/",
            &req("https://example.com/"),
            &key,
            now(),
        )
        .unwrap();
        // __Secure- needs Secure.
        assert_eq!(
            jar.set_from_header(
                "__Secure-b=1; Path=/",
                &req("https://example.com/"),
                &key,
                now()
            ),
            Err(CookieReject::PrefixViolation)
        );
        jar.set_from_header(
            "__Secure-b=1; Secure; Path=/",
            &req("https://example.com/"),
            &key,
            now(),
        )
        .unwrap();
    }

    #[test]
    fn http_date_all_three_formats() {
        // RFC 9110 example instant: Sun, 06 Nov 1994 08:49:37 GMT
        // = 784111777 seconds since the epoch.
        let expected = SystemTime::UNIX_EPOCH + Duration::from_secs(784_111_777);
        assert_eq!(
            parse_http_date("Sun, 06 Nov 1994 08:49:37 GMT"),
            Some(expected)
        );
        assert_eq!(
            parse_http_date("Sunday, 06-Nov-94 08:49:37 GMT"),
            Some(expected)
        );
        assert_eq!(parse_http_date("Sun Nov  6 08:49:37 1994"), Some(expected));
        assert_eq!(parse_http_date("not a date"), None);
        assert_eq!(parse_http_date("Sun, 32 Nov 1994 08:49:37 GMT"), None);
        assert_eq!(parse_http_date("Sun, 06 Foo 1994 08:49:37 GMT"), None);
    }

    #[test]
    fn same_site_host_comparison() {
        let top = Origin::parse("https://news.example.com/").unwrap();
        assert!(is_same_site(
            &Url::parse("https://example.com/x").unwrap(),
            &top
        ));
        assert!(is_same_site(
            &Url::parse("https://a.news.example.com/").unwrap(),
            &top
        ));
        assert!(!is_same_site(
            &Url::parse("https://other.test/").unwrap(),
            &top
        ));
        // Scheme class differs: http request is not same-site
        // with an https site.
        assert!(!is_same_site(
            &Url::parse("http://example.com/").unwrap(),
            &top
        ));
        // M3-07 PSL: tenants of a private public suffix are
        // distinct sites (the old suffix approximation merged
        // them).
        let pages_top = Origin::parse("https://a.github.io/").unwrap();
        assert!(!is_same_site(
            &Url::parse("https://b.github.io/").unwrap(),
            &pages_top
        ));
        assert!(is_same_site(
            &Url::parse("https://www.a.github.io/").unwrap(),
            &pages_top
        ));
        // IP literals compare by equality only.
        let ip_top = Origin::parse("http://127.0.0.1:9000/").unwrap();
        assert!(is_same_site(
            &Url::parse("http://127.0.0.1:8000/").unwrap(),
            &ip_top
        ));
        assert!(!is_same_site(
            &Url::parse("http://127.0.0.2/").unwrap(),
            &ip_top
        ));
    }

    #[test]
    fn public_suffix_domain_rejected() {
        // M3-07: a Domain attribute naming a public suffix is
        // refused even when it covers the request host.
        let mut jar = CookieJar::new();
        let pages_key = first_party("https://a.github.io/");
        assert_eq!(
            jar.set_from_header(
                "x=1; Domain=github.io; Path=/",
                &req("https://a.github.io/"),
                &pages_key,
                now()
            ),
            Err(CookieReject::PublicSuffixDomain)
        );
        let uk_key = first_party("https://shop.example.co.uk/");
        assert_eq!(
            jar.set_from_header(
                "y=1; Domain=co.uk; Path=/",
                &req("https://shop.example.co.uk/"),
                &uk_key,
                now()
            ),
            Err(CookieReject::PublicSuffixDomain)
        );
        // The registrable domain itself remains storable and
        // is sent to sub-domains.
        jar.set_from_header(
            "z=1; Domain=example.co.uk; Path=/",
            &req("https://shop.example.co.uk/"),
            &uk_key,
            now(),
        )
        .unwrap();
        assert_eq!(jar.len(), 1);
    }

    #[test]
    fn domain_equal_host_is_host_only_not_rejected() {
        // Critical-review round 2: `Domain=` equal to the
        // request host canonicalises to a host-only cookie
        // (RFC 6265bis) even when the host is a public suffix
        // or single label — dev servers (`Domain=localhost`)
        // and suffix hosts themselves keep working, while a
        // *parent* suffix Domain is still refused (see
        // `public_suffix_domain_rejected`).
        let mut jar = CookieJar::new();
        let local_key = first_party("http://localhost:8080/");
        jar.set_from_header(
            "sid=1; Domain=localhost; Path=/",
            &req("http://localhost:8080/login"),
            &local_key,
            now(),
        )
        .unwrap();
        let pages_key = first_party("https://github.io/");
        jar.set_from_header(
            "sid=2; Domain=github.io; Path=/",
            &req("https://github.io/"),
            &pages_key,
            now(),
        )
        .unwrap();
        assert_eq!(jar.len(), 2);
        assert!(jar.cookies.iter().all(|c| c.is_host_only()));
        assert!(jar.cookies.iter().all(|c| c.name == "sid"));

        // Round 3: an ordinary registrable host with
        // `Domain=` equal to itself stays a *domain* cookie —
        // sent to sub-domains, as before this PR.
        let mut jar2 = CookieJar::new();
        let example_key = first_party("https://example.com/");
        jar2.set_from_header(
            "wide=1; Domain=example.com; Path=/",
            &req("https://example.com/"),
            &example_key,
            now(),
        )
        .unwrap();
        assert!(!jar2.cookies[0].is_host_only());
        assert_eq!(
            jar2.cookie_header(
                &RequestInfo::new("https", "www.example.com", "/", true),
                &example_key,
                SendContext::same_site(),
                now()
            ),
            "wide=1"
        );

        // `__Host-` forbids a Domain attribute outright, even
        // one equal to the host (registrable or suffix alike).
        assert_eq!(
            jar2.set_from_header(
                "__Host-a=1; Secure; Path=/; Domain=example.com",
                &req("https://example.com/"),
                &example_key,
                now()
            ),
            Err(CookieReject::PrefixViolation)
        );
        assert_eq!(
            jar.set_from_header(
                "__Host-b=1; Secure; Path=/; Domain=localhost",
                &RequestInfo::new("https", "localhost", "/", true),
                &local_key,
                now()
            ),
            Err(CookieReject::PrefixViolation)
        );
    }

    #[test]
    fn longer_paths_sort_first() {
        let mut jar = CookieJar::new();
        let key = first_party("https://example.com/");
        jar.set_from_header("root=1; Path=/", &req("https://example.com/"), &key, now())
            .unwrap();
        jar.set_from_header(
            "deep=1; Path=/a/b",
            &req("https://example.com/a/b/c"),
            &key,
            now(),
        )
        .unwrap();
        let header = jar.cookie_header(
            &req("https://example.com/a/b/c"),
            &key,
            SendContext::same_site(),
            now(),
        );
        assert_eq!(header, "deep=1; root=1");
    }

    #[test]
    fn replacement_keeps_single_cookie() {
        let mut jar = CookieJar::new();
        let key = first_party("https://example.com/");
        jar.set_from_header("a=1; Path=/", &req("https://example.com/"), &key, now())
            .unwrap();
        jar.set_from_header(
            "a=2; Path=/",
            &req("https://example.com/"),
            &key,
            now() + Duration::from_secs(5),
        )
        .unwrap();
        assert_eq!(jar.len(), 1);
        assert_eq!(
            jar.cookie_header(
                &req("https://example.com/"),
                &key,
                SendContext::same_site(),
                now()
            ),
            "a=2"
        );
    }

    #[test]
    fn snapshot_round_trips_and_rejects_garbage() {
        let mut jar = CookieJar::new();
        let key = first_party("https://example.com/");
        jar.set_from_header(
            "sid=abc; Path=/; HttpOnly; Secure; Max-Age=3600",
            &req("https://example.com/"),
            &key,
            now(),
        )
        .unwrap();
        jar.set_from_header(
            "theme=dark; Path=/",
            &req("https://example.com/"),
            &key,
            now(),
        )
        .unwrap();
        let bytes = jar.snapshot();
        let mut restored = CookieJar::restore_snapshot(&bytes).expect("snapshot restores");
        assert_eq!(restored.len(), 2);
        assert_eq!(
            restored.cookie_header(
                &req("https://example.com/"),
                &key,
                SendContext::same_site(),
                now()
            ),
            "sid=abc; theme=dark"
        );
        // HttpOnly survives the round trip as script-invisible.
        let visible = restored.script_visible(&req("https://example.com/"), &key, now());
        assert_eq!(visible.len(), 1);
        assert_eq!(visible[0].name(), "theme");
        // Garbage and truncated snapshots are refused, not
        // partially restored.
        assert!(CookieJar::restore_snapshot(b"not a snapshot").is_err());
        assert!(CookieJar::restore_snapshot(&bytes[..bytes.len() - 3]).is_err());
        let mut trailing = bytes.clone();
        trailing.push(0);
        assert!(CookieJar::restore_snapshot(&trailing).is_err());
        // A crafted far-future `created` timestamp (the last
        // 12 bytes: i64 seconds + u32 nanos) is refused, never
        // overflowing the epoch addition on narrow platforms.
        let mut crafted = bytes.clone();
        let end = crafted.len();
        crafted[end - 12..end - 4].copy_from_slice(&i64::MAX.to_le_bytes());
        assert!(CookieJar::restore_snapshot(&crafted).is_err());
    }
}
