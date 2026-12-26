//! Public-suffix-list registrable-domain reduction (M3-07).
//!
//! The site computation every boundary in this crate shares —
//! cookie `Domain=` validation, same-site tests (Fetch/COEP and
//! the cookie jar), and the top-level site a partitioned
//! [`StorageKey`] is scoped by — is reduction of a host to its
//! registrable domain (eTLD+1) under Mozilla's Public Suffix
//! List. Before this module, each consumer approximated eTLD+1
//! by suffix matching (`a.github.io` and `b.github.io` counted
//! as the same site) or left the reduction to a caller-supplied
//! value. The list itself comes from the vetted `psl` crate
//! (bundled compiled list, no build-time download; ADR 0043) —
//! this module is the Spiral-owned policy surface over it:
//! host normalisation, IP-literal and single-label fallbacks,
//! and the origin-level site reduction.
//!
//! Fallback rule (deliberate, documented): a host with no
//! registrable domain — an IP literal, a single label, or a
//! public suffix itself (`github.io`, `com`) — is its own site.
//! That is the PSL algorithm's reading (`github.io` has no
//! registrable domain), and for IP literals it matches the
//! site definition (an IP host's site is the host itself).
//! [`is_public_suffix`] is the strict form used where a public
//! suffix must be refused outright (cookie `Domain=`).

use spiral_context::Origin;

/// Normalise a host for PSL lookup and comparison: trim,
/// strip IPv6 brackets, strip a trailing dot, lowercase.
fn normalise_host(host: &str) -> String {
    let host = host.trim();
    let host = host.strip_prefix('[').unwrap_or(host);
    let host = host.strip_suffix(']').unwrap_or(host);
    host.trim_end_matches('.').to_ascii_lowercase()
}

/// Whether a normalised host is an IP literal (v4 or v6).
fn is_ip_host(host: &str) -> bool {
    host.parse::<std::net::IpAddr>().is_ok()
}

/// The registrable domain (eTLD+1) of `host` under the public
/// suffix list, including private-section suffixes (`github.io`
/// and friends): `www.example.co.uk` → `example.co.uk`,
/// `a.github.io` → `a.github.io`. Returns `None` when the host
/// has no registrable domain — it is an IP literal, empty, a
/// single label, or a public suffix itself. The returned host
/// is normalised (lowercase, no trailing dot).
#[must_use]
pub fn registrable_domain(host: &str) -> Option<String> {
    let host = normalise_host(host);
    if host.is_empty() || is_ip_host(&host) {
        return None;
    }
    psl::domain_str(&host).map(normalise_host)
}

/// The public suffix of `host` under the list (`example.co.uk`
/// → `co.uk`), or `None` for IP literals and empty hosts.
#[must_use]
pub fn public_suffix(host: &str) -> Option<String> {
    let host = normalise_host(host);
    if host.is_empty() || is_ip_host(&host) {
        return None;
    }
    psl::suffix_str(&host).map(normalise_host)
}

/// Whether `host` is itself a public suffix (`github.io`,
/// `co.uk`, `com`). A cookie `Domain=` attribute naming one of
/// these must be refused (RFC 6265bis: the domain attribute
/// must not be a public suffix), and such a host has no
/// registrable domain. IP literals are never public suffixes.
#[must_use]
pub fn is_public_suffix(host: &str) -> bool {
    let host = normalise_host(host);
    if host.is_empty() || is_ip_host(&host) {
        return false;
    }
    public_suffix(&host).is_some_and(|suffix| suffix == host)
}

/// The site host for `host`: its registrable domain when it has
/// one, otherwise the host itself (IP literals, single labels,
/// and public suffixes are their own site). The result is
/// normalised.
#[must_use]
pub fn site_host(host: &str) -> String {
    let host = normalise_host(host);
    registrable_domain(&host).unwrap_or(host)
}

/// Whether two hosts are on the same site (registrable domains
/// equal, schemes not considered here — callers apply the
/// scheme-class rule). IP-literal hosts compare by equality
/// only.
#[must_use]
pub fn hosts_same_site(a: &str, b: &str) -> bool {
    let a = normalise_host(a);
    let b = normalise_host(b);
    if a.is_empty() || b.is_empty() {
        return false;
    }
    if is_ip_host(&a) || is_ip_host(&b) {
        return a == b;
    }
    site_host(&a) == site_host(&b)
}

/// Reduce an origin to its site: same scheme, host reduced to
/// the registrable domain, port dropped (a site carries no
/// port). This is the value a partitioned [`StorageKey`]
/// top-site and `Client::set_top_level_site` are scoped by, so
/// `https://news.example.com:8443/` and
/// `https://blog.example.com/` reduce to the same site
/// (`https://example.com`) instead of fragmenting partitions
/// per sub-domain or port. When the reduction cannot be
/// represented as an origin (it always can for tuple origins),
/// the input origin is returned unchanged.
#[must_use]
pub fn site_for_origin(origin: &Origin) -> Origin {
    let host = site_host(origin.host());
    if host.is_empty() {
        return origin.clone();
    }
    // `Origin::host()` serialises IPv6 bracketed, but
    // `site_host` strips the brackets; re-bracket a host
    // containing `:` so the rebuilt URL parses and the port
    // really is dropped for IPv6 sites too (review round 1).
    let host = if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]")
    } else {
        host
    };
    Origin::parse(&format!("{}://{}", origin.scheme(), host)).unwrap_or_else(|| origin.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registrable_domain_basic_cases() {
        assert_eq!(
            registrable_domain("example.com").as_deref(),
            Some("example.com")
        );
        assert_eq!(
            registrable_domain("www.example.com").as_deref(),
            Some("example.com")
        );
        assert_eq!(
            registrable_domain("a.b.example.com").as_deref(),
            Some("example.com")
        );
        assert_eq!(
            registrable_domain("www.example.co.uk").as_deref(),
            Some("example.co.uk")
        );
        // Case and trailing dot are normalised away.
        assert_eq!(
            registrable_domain("WWW.Example.COM.").as_deref(),
            Some("example.com")
        );
    }

    #[test]
    fn registrable_domain_private_suffixes() {
        // `github.io` is a private-section public suffix: each
        // sub-domain is its own registrable domain (the case the
        // old suffix approximation got wrong).
        assert_eq!(
            registrable_domain("a.github.io").as_deref(),
            Some("a.github.io")
        );
        assert_eq!(
            registrable_domain("b.github.io").as_deref(),
            Some("b.github.io")
        );
        assert_eq!(registrable_domain("github.io"), None);
        assert!(is_public_suffix("github.io"));
        assert!(!is_public_suffix("a.github.io"));
    }

    #[test]
    fn registrable_domain_public_suffix_itself() {
        assert_eq!(registrable_domain("com"), None);
        assert_eq!(registrable_domain("co.uk"), None);
        assert!(is_public_suffix("com"));
        assert!(is_public_suffix("co.uk"));
        assert!(!is_public_suffix("example.co.uk"));
        assert_eq!(public_suffix("www.example.co.uk").as_deref(), Some("co.uk"));
        assert_eq!(public_suffix("a.github.io").as_deref(), Some("github.io"));
    }

    #[test]
    fn registrable_domain_no_registrable_cases() {
        // IP literals have no registrable domain.
        assert_eq!(registrable_domain("127.0.0.1"), None);
        assert_eq!(registrable_domain("[::1]"), None);
        assert!(!is_public_suffix("127.0.0.1"));
        // Single label: no registrable domain, own site.
        assert_eq!(registrable_domain("localhost"), None);
        assert_eq!(registrable_domain(""), None);
        assert_eq!(registrable_domain("example"), None);
    }

    #[test]
    fn registrable_domain_unknown_tld_default_rule() {
        // Unlisted TLDs fall under the PSL `*` default rule: the
        // last label is the suffix.
        assert_eq!(
            registrable_domain("example.example").as_deref(),
            Some("example.example")
        );
        assert_eq!(
            registrable_domain("b.example.example").as_deref(),
            Some("example.example")
        );
        assert_eq!(
            registrable_domain("news.example").as_deref(),
            Some("news.example")
        );
    }

    #[test]
    fn registrable_domain_exception_and_wildcard_rules() {
        // PSL exception rule `!city.kawasaki.jp`: the suffix is
        // `kawasaki.jp`, so the registrable domain of
        // `www.city.kawasaki.jp` is `city.kawasaki.jp`.
        assert_eq!(
            registrable_domain("www.city.kawasaki.jp").as_deref(),
            Some("city.kawasaki.jp")
        );
        // PSL wildcard rule `*.ck` with exception `!www.ck`:
        // `www.ck` is registrable (its suffix is `ck`), while
        // `b.ck` is a public suffix under the wildcard and
        // `a.b.ck` registrable is the full host.
        assert_eq!(registrable_domain("www.ck").as_deref(), Some("www.ck"));
        assert!(!is_public_suffix("www.ck"));
        assert_eq!(registrable_domain("b.ck"), None);
        assert!(is_public_suffix("b.ck"));
        assert_eq!(registrable_domain("a.b.ck").as_deref(), Some("a.b.ck"));
    }

    #[test]
    fn registrable_domain_punycode_hosts() {
        // M3-47: hosts reach this module from `Url`/`Origin`
        // already in punycode (the parser's IDNA step): suffix
        // matching must work on the encoded form, and the
        // encoded and decoded spellings of one name must land
        // on the same site.
        assert_eq!(
            registrable_domain("www.xn--bcher-kva.de").as_deref(),
            Some("xn--bcher-kva.de")
        );
        assert_eq!(
            registrable_domain("xn--bcher-kva.de").as_deref(),
            Some("xn--bcher-kva.de")
        );
        assert!(hosts_same_site("www.xn--bcher-kva.de", "xn--bcher-kva.de"));
        assert!(hosts_same_site("a.xn--bcher-kva.de", "b.xn--bcher-kva.de"));
        assert!(!hosts_same_site(
            "www.xn--bcher-kva.de",
            "www.xn--mnchen-3ya.de"
        ));
        // The real entry path: a Unicode URL parses to the
        // punycode host, and its site reduction is the encoded
        // registrable domain.
        let origin = Origin::parse("https://www.bücher.de/page").expect("idna origin");
        assert_eq!(origin.host(), "www.xn--bcher-kva.de");
        let site = site_for_origin(&origin);
        assert_eq!(site.host(), "xn--bcher-kva.de");
        assert_eq!(site.serialise(), "https://xn--bcher-kva.de");
        // A punycode public-suffix TLD stays a suffix: the
        // registrable domain keeps the full encoded name.
        assert_eq!(
            registrable_domain("www.example.xn--p1ai").as_deref(),
            Some("example.xn--p1ai")
        );
        assert!(is_public_suffix("xn--p1ai"));
    }

    #[test]
    fn site_host_fallbacks() {
        assert_eq!(site_host("www.example.com"), "example.com");
        assert_eq!(site_host("a.github.io"), "a.github.io");
        assert_eq!(site_host("github.io"), "github.io");
        assert_eq!(site_host("127.0.0.1"), "127.0.0.1");
        assert_eq!(site_host("[::1]"), "::1");
        assert_eq!(site_host("localhost"), "localhost");
        assert_eq!(site_host("EXAMPLE.com."), "example.com");
    }

    #[test]
    fn hosts_same_site_cases() {
        assert!(hosts_same_site("news.example.com", "blog.example.com"));
        assert!(hosts_same_site("example.com", "www.example.com"));
        assert!(hosts_same_site("a.example.co.uk", "b.example.co.uk"));
        assert!(!hosts_same_site("a.github.io", "b.github.io"));
        assert!(hosts_same_site("a.github.io", "www.a.github.io"));
        assert!(!hosts_same_site("example.com", "other.test"));
        assert!(hosts_same_site("127.0.0.1", "127.0.0.1"));
        assert!(!hosts_same_site("127.0.0.1", "127.0.0.2"));
        assert!(!hosts_same_site("", "example.com"));
    }

    #[test]
    fn site_for_origin_reduces_host_and_drops_port() {
        let news = Origin::parse("https://news.example.com:8443/page").unwrap();
        let site = site_for_origin(&news);
        assert_eq!(site.scheme(), "https");
        assert_eq!(site.host(), "example.com");
        assert_eq!(site.port(), None);
        assert_eq!(site.serialise(), "https://example.com");

        // Sub-domains of one registrable domain share a site.
        let blog = Origin::parse("https://blog.example.com/").unwrap();
        assert_eq!(site_for_origin(&blog), site);

        // A private-suffix host is its own site.
        let pages = Origin::parse("https://a.github.io/").unwrap();
        assert_eq!(site_for_origin(&pages).host(), "a.github.io");

        // IP origins keep their host (port still dropped: sites
        // carry no port).
        let ip = Origin::parse("http://127.0.0.1:8080/").unwrap();
        let ip_site = site_for_origin(&ip);
        assert_eq!(ip_site.host(), "127.0.0.1");
        assert_eq!(ip_site.port(), None);

        // IPv6 origins: the host is rebuilt bracketed so the
        // reduction parses and the port is dropped too.
        let v6 = Origin::parse("https://[2001:db8::1]:8443/").unwrap();
        let v6_site = site_for_origin(&v6);
        assert_eq!(v6_site.host(), "[2001:db8::1]");
        assert_eq!(v6_site.port(), None);
        assert_eq!(v6_site.serialise(), "https://[2001:db8::1]");
    }
}
