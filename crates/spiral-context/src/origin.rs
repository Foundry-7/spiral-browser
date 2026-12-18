//! Origin — identifies a web origin (scheme + host + port).
//!
//! Origins are the isolation boundary for Spiral's shared-everything
//! renderer. Each origin gets its own context, its own capability
//! set, and its own DOM.
//!
//! Parsing goes through the single-owner `spiral_core::Url`
//! parser (ADR 0012): there is no second minimal URL parser
//! here. The stored `port` is the URL's explicit non-default
//! port (`None` when absent or elided as the scheme default),
//! and `host` is the serialised host form (bracketed for IPv6,
//! punycode for internationalised domains).

use std::fmt;

use spiral_core::Url;

/// A web origin: scheme + host + port.
///
/// Two origins are equal iff all three components match.
/// This is the standard web-origin model (RFC 6454).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Origin {
    scheme: String,
    host: String,
    port: Option<u16>,
}

impl Origin {
    /// Parse an origin from a URL string via `spiral_core::Url`.
    ///
    /// Returns `None` on malformed input, and also for URLs
    /// without a tuple origin (WHATWG URL §4.7): every scheme
    /// other than `ftp`, `http`, `https`, `ws`, and `wss` has an
    /// opaque origin — including `file:` URLs and non-special
    /// schemes carrying a host (`foo://h/…`) — as do URLs with
    /// no host or an empty host, none of which this type can
    /// represent.
    #[must_use]
    pub fn parse(url: &str) -> Option<Self> {
        let parsed = Url::parse(url).ok()?;
        if !matches!(parsed.scheme(), "ftp" | "http" | "https" | "ws" | "wss") {
            return None;
        }
        let host = parsed.host_str()?;
        if host.is_empty() {
            return None;
        }
        Some(Self {
            scheme: parsed.scheme().to_string(),
            host,
            port: parsed.port(),
        })
    }

    /// The scheme (e.g. `"https"`).
    #[must_use]
    pub fn scheme(&self) -> &str {
        &self.scheme
    }

    /// The host (e.g. `"example.com"`).
    #[must_use]
    pub fn host(&self) -> &str {
        &self.host
    }

    /// The port, when explicitly specified and not the scheme
    /// default.
    #[must_use]
    pub fn port(&self) -> Option<u16> {
        self.port
    }

    /// The serialised origin (e.g. `"https://example.com:443"`).
    #[must_use]
    pub fn serialise(&self) -> String {
        match self.port {
            Some(port) => format!("{}://{}:{}", self.scheme, self.host, port),
            None => format!("{}://{}", self.scheme, self.host),
        }
    }

    /// Whether `other` is the same origin as this one (M2-11
    /// SOP spelling): scheme, host, and port all equal, with
    /// the scheme-default port normalised away by the parser
    /// (`https://example.com:443` and `https://example.com`
    /// parse to equal origins). The `Url`-level test
    /// (`spiral_network::policy::is_same_origin`) additionally
    /// refuses opaque origins (`'null'`), which this type
    /// cannot represent — every `Origin` here is a tuple origin.
    #[must_use]
    pub fn is_same_origin(&self, other: &Origin) -> bool {
        self == other
    }

    /// Whether this origin is a secure-context origin
    /// (`https`/`wss`): the mixed-content and downgrade surface
    /// (M2-11) keys off this classification.
    #[must_use]
    pub fn is_secure(&self) -> bool {
        matches!(self.scheme.as_str(), "https" | "wss")
    }
}

impl fmt::Display for Origin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.serialise())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_simple_https() {
        let origin = Origin::parse("https://example.com/path").unwrap();
        assert_eq!(origin.scheme(), "https");
        assert_eq!(origin.host(), "example.com");
        assert_eq!(origin.port(), None);
    }

    #[test]
    fn parse_with_port() {
        let origin = Origin::parse("http://localhost:8080").unwrap();
        assert_eq!(origin.scheme(), "http");
        assert_eq!(origin.host(), "localhost");
        assert_eq!(origin.port(), Some(8080));
    }

    #[test]
    fn parse_malformed_returns_none() {
        assert!(Origin::parse("not a url").is_none());
        assert!(Origin::parse("https://").is_none());
        assert!(Origin::parse("://host").is_none());
    }

    #[test]
    fn equality_by_components() {
        let a = Origin::parse("https://example.com").unwrap();
        let b = Origin::parse("https://example.com/page").unwrap();
        assert_eq!(a, b);
    }

    #[test]
    fn inequality_by_scheme() {
        let a = Origin::parse("http://example.com").unwrap();
        let b = Origin::parse("https://example.com").unwrap();
        assert_ne!(a, b);
    }

    #[test]
    fn inequality_by_port() {
        let a = Origin::parse("http://example.com:80").unwrap();
        let b = Origin::parse("http://example.com:8080").unwrap();
        assert_ne!(a, b);
    }

    #[test]
    fn serialise_round_trip() {
        let origin = Origin::parse("https://example.com:443/path?q=1").unwrap();
        let serialised = origin.serialise();
        let reparsed = Origin::parse(&serialised).unwrap();
        assert_eq!(origin, reparsed);
    }

    #[test]
    fn display_format() {
        let origin = Origin::parse("https://example.com").unwrap();
        assert_eq!(format!("{origin}"), "https://example.com");
    }

    #[test]
    fn default_port_is_elided() {
        let with_default = Origin::parse("http://example.com:80/").unwrap();
        let without = Origin::parse("http://example.com/").unwrap();
        assert_eq!(with_default, without);
        assert_eq!(with_default.port(), None);
        let explicit = Origin::parse("http://example.com:8080/").unwrap();
        assert_eq!(explicit.port(), Some(8080));
        assert_ne!(with_default, explicit);
    }

    #[test]
    fn userinfo_is_not_part_of_the_origin() {
        let origin = Origin::parse("https://user:pass@example.com/x").unwrap();
        assert_eq!(origin.host(), "example.com");
    }

    #[test]
    fn idna_host_is_stored_as_punycode() {
        let origin = Origin::parse("https://bücher.de/").unwrap();
        assert_eq!(origin.host(), "xn--bcher-kva.de");
    }

    #[test]
    fn ipv6_origin_round_trips() {
        let origin = Origin::parse("http://[::1]:8080/x").unwrap();
        assert_eq!(origin.host(), "[::1]");
        assert_eq!(origin.serialise(), "http://[::1]:8080");
        assert_eq!(Origin::parse(&origin.serialise()).unwrap(), origin);
    }

    #[test]
    fn urls_without_tuple_origin_return_none() {
        assert!(Origin::parse("about:blank").is_none());
        assert!(Origin::parse("file:///etc/passwd").is_none());
        assert!(Origin::parse("mailto:user@example.org").is_none());
        // Opaque origins (§4.7) even though a host is present:
        // `file:` and non-special schemes have no tuple origin.
        assert!(Origin::parse("file://host/etc/passwd").is_none());
        assert!(Origin::parse("foo://h/x").is_none());
    }

    #[test]
    fn tuple_schemes_parse_as_origins() {
        for (url, scheme) in [
            ("ftp://h/x", "ftp"),
            ("ws://h/x", "ws"),
            ("wss://h/x", "wss"),
        ] {
            let origin = Origin::parse(url).unwrap();
            assert_eq!(origin.scheme(), scheme);
            assert_eq!(origin.host(), "h");
        }
    }

    #[test]
    fn same_origin_and_secure_classification() {
        // M2-11: default-port normalisation is the parser's, so
        // equality already encodes it.
        let a = Origin::parse("https://example.com:443/x").unwrap();
        let b = Origin::parse("https://example.com/y").unwrap();
        assert!(a.is_same_origin(&b));
        assert!(a.is_secure());
        assert!(!Origin::parse("http://example.com/").unwrap().is_secure());
        assert!(Origin::parse("wss://example.com/").unwrap().is_secure());
        assert!(!Origin::parse("ws://example.com/").unwrap().is_secure());
        assert!(!a.is_same_origin(&Origin::parse("https://example.com:8443/").unwrap()));
    }
}
