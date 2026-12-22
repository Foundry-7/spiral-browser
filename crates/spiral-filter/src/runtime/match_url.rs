//! URL host extraction — the host the browser will dial.
//!
//! Migration (M3-07, completing the M2-02 follow-up): host
//! extraction runs on the single-owner `spiral_core::Url`
//! parser (ADR 0012) instead of a hand splitter. The old
//! splitter searched the whole string for the last `@`, so a
//! literal `@` in the path made it read the path segment as
//! the host while the dial went to the authority (the M2-02
//! canonicalisation divergence); WHATWG canonicalisation
//! tricks (`doubleclick%2Enet`, integer-form IPs, backslash
//! separators, excess slashes) likewise produced a different
//! host here than at dial time. Parsing with the same parser
//! the network layer dials from closes that class by
//! construction: the host extracted here is the host the
//! client resolves.
//!
//! Supported forms: `http://`/`https://` URLs (the schemes the
//! network layer dials). Other schemes return `None`, as do
//! unparseable inputs and URLs with no host. The returned host
//! is the parser's canonical form: lowercased punycode domain,
//! dotted IPv4, or unbracketed IPv6 literal.

/// Extract the canonical host from an `http://`/`https://` URL
/// string. Returns `None` for other schemes, unparseable
/// input, or a URL with no host.
#[must_use]
pub fn extract_host(url: &str) -> Option<String> {
    let parsed = spiral_core::Url::parse(url).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    let host = parsed.host_str()?;
    if host.is_empty() {
        return None;
    }
    // `host_str` is the serialised form (IPv6 bracketed); the
    // filter matches against unbracketed host names, the same
    // form the resolver and pool keys use.
    let host = host
        .strip_prefix('[')
        .and_then(|stripped| stripped.strip_suffix(']'))
        .unwrap_or(&host);
    if host.is_empty() {
        None
    } else {
        Some(host.to_ascii_lowercase())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn basic_https() {
        assert_eq!(
            extract_host("https://example.com/"),
            Some("example.com".to_string())
        );
        assert_eq!(
            extract_host("https://example.com"),
            Some("example.com".to_string())
        );
    }

    #[test]
    fn basic_http() {
        assert_eq!(
            extract_host("http://example.com/foo"),
            Some("example.com".to_string())
        );
    }

    #[test]
    fn with_port() {
        assert_eq!(
            extract_host("https://example.com:8080/x"),
            Some("example.com".to_string())
        );
    }

    #[test]
    fn with_userinfo() {
        assert_eq!(
            extract_host("https://u:p@example.com/x"),
            Some("example.com".to_string())
        );
    }

    #[test]
    fn with_query_and_fragment() {
        assert_eq!(
            extract_host("https://example.com/x?y=1#z"),
            Some("example.com".to_string())
        );
    }

    #[test]
    fn host_is_lowercased() {
        assert_eq!(
            extract_host("https://EXAMPLE.COM/"),
            Some("example.com".to_string())
        );
    }

    #[test]
    fn rejects_non_http_scheme() {
        assert_eq!(extract_host("ftp://example.com"), None);
        assert_eq!(extract_host("file:///etc/passwd"), None);
        assert_eq!(extract_host("javascript:alert(1)"), None);
        assert_eq!(extract_host("ws://example.com/socket"), None);
    }

    #[test]
    fn rejects_empty_host_and_garbage() {
        assert_eq!(extract_host("https://"), None);
        assert_eq!(extract_host("not a url"), None);
        assert_eq!(extract_host(""), None);
    }

    #[test]
    fn canonical_host_is_the_dialled_host() {
        // M3-07 migration cases: shapes where the old splitter
        // and the dialling parser disagreed on the host. The
        // filter must see the host the client resolves.
        //
        // `@` in the path, not userinfo.
        assert_eq!(
            extract_host("https://doubleclick.net/@example.com/"),
            Some("doubleclick.net".to_string())
        );
        // Backslash ends the authority for special schemes.
        assert_eq!(
            extract_host("https://doubleclick.net\\@example.com/"),
            Some("doubleclick.net".to_string())
        );
        // Percent-encoded dot in the host decodes.
        assert_eq!(
            extract_host("https://doubleclick%2Enet/"),
            Some("doubleclick.net".to_string())
        );
        // Excess slashes collapse (WHATWG special-scheme rule):
        // `https:///foo` dials host `foo`, so the filter sees
        // `foo` — the pre-migration `None` here was the
        // divergence this migration removes.
        assert_eq!(extract_host("https:///foo"), Some("foo".to_string()));
        // Integer-form IPv4 host canonicalises to dotted quad.
        assert_eq!(
            extract_host("https://2130706433/"),
            Some("127.0.0.1".to_string())
        );
        // IDNA hosts reach the filter in punycode, as dialled.
        assert_eq!(
            extract_host("https://bücher.de/"),
            Some("xn--bcher-kva.de".to_string())
        );
    }

    #[test]
    fn ipv6_host_is_unbracketed() {
        assert_eq!(
            extract_host("https://[::1]:8080/x"),
            Some("::1".to_string())
        );
    }
}
