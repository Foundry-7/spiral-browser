//! Provenance (ADR-0009): clean-room Rust port guided by Miton's
//! agent specifications under the owner grant
//! (`docs/decisions/0009-miton-salvage.md`). No Miton source text
//! is reproduced here; behaviour is re-derived from the documented
//! contracts and reimplemented from scratch.
//!
//! Trust establishment for agent tool calls (M3-20, ADR 0036).
//! Two questions are answered here, before the trust×mode matrix
//! in [`crate::policy`] runs:
//!
//! - [`classify`] derives [`OriginTrust`] from the page a call
//!   acts on: the operator-enrolled origin list is the only path
//!   to [`OriginTrust::Trusted`], and everything unknown, opaque
//!   or unparseable fails closed to [`OriginTrust::Untrusted`].
//! - [`generate_bearer_token`] / [`bearer_token_matches`] mint
//!   and check the per-launch bearer token that authenticates
//!   clients of the loopback Streamable HTTP MCP transport.
//!
//! This module holds no state: the caller (the MCP bridge) owns
//! the operator's trusted-origin list and the minted token, and
//! recomputes trust per tool call so a bridge enrolled for one
//! origin can never stay trusted on another page's content.

use spiral_core::Url;
use spiral_crypto::Crypto;
use thiserror::Error;

use crate::policy::OriginTrust;

/// Number of CSPRNG bytes behind one MCP HTTP bearer token
/// (256-bit; serialised as 64 lowercase hex characters).
const BEARER_TOKEN_BYTES: usize = 32;

/// The serialised origin of `raw`, when `raw` parses as an
/// absolute URL with a tuple origin. `None` for unparseable
/// input and for opaque origins (WHATWG serialises every
/// opaque origin as `"null"`: non-tuple schemes such as
/// `file:`/`mailto:`/`foo://`, and URLs without a host).
/// Parsing through [`Url`] normalises scheme/host case and
/// elides default ports, so `https://shop.example.org:443`
/// and `https://SHOP.example.org` serialise identically.
fn serialised_origin(raw: &str) -> Option<String> {
    let parsed = Url::parse(raw).ok()?;
    let origin = parsed.serialised_origin();
    (origin != "null").then_some(origin)
}

/// Derive the [`OriginTrust`] to judge one tool call by, from
/// the page it acts on (M3-20, ADR 0036).
///
/// `current_origin` is the serialised origin of the loaded
/// page (or `None` when no page is loaded);
/// `redirect_final_url` is the resolved final URL once any
/// redirect chain settled (`None` when no chain was resolved).
/// The redirect-final origin, when supplied, is authoritative
/// for the content actually loaded: a final origin that
/// differs from the requested/current origin is judged on its
/// own, never on the requested origin's trust — an enrolled
/// origin's open redirector landing on an unenrolled page is
/// [`OriginTrust::Untrusted`], and a supplied-but-unparseable
/// `redirect_final_url` fails closed rather than falling back
/// to the current origin's trust.
///
/// The result is [`OriginTrust::Trusted`] exactly when the
/// effective origin (redirect-final if supplied, else current)
/// serialises to an operator-enrolled origin in
/// `operator_trusted_origins`. Enrolment entries are normalised
/// through the URL parser the same way, so an entry carrying a
/// path or a default port still denotes its origin; entries
/// that do not parse, or parse to an opaque origin, enrol
/// nothing (an opaque origin such as `"null"` can never become
/// trusted by listing it).
///
/// Everything else is [`OriginTrust::Untrusted`]: no origin at
/// all, an unparseable or opaque origin, or a parseable origin
/// the operator has not enrolled. Derivation is binary by
/// design — [`OriginTrust::Unverified`] remains available to
/// callers that carry explicit provenance of their own (the
/// evaluation harness), but page-derived trust has only two
/// honest values: enrolled by the operator, or not.
#[must_use]
pub fn classify<S: AsRef<str>>(
    current_origin: Option<&str>,
    redirect_final_url: Option<&str>,
    operator_trusted_origins: &[S],
) -> OriginTrust {
    let effective = redirect_final_url.or(current_origin);
    let Some(effective_origin) = effective.and_then(serialised_origin) else {
        return OriginTrust::Untrusted;
    };
    let enrolled = operator_trusted_origins
        .iter()
        .filter_map(|entry| serialised_origin(entry.as_ref()))
        .any(|origin| origin == effective_origin);
    if enrolled {
        OriginTrust::Trusted
    } else {
        OriginTrust::Untrusted
    }
}

/// Why per-launch bearer-token generation failed. Generation
/// failure fails closed: the HTTP transport must refuse to
/// start unauthenticated rather than fall back to no token.
/// The message carries only the CSPRNG failure, never token
/// material (there is none when generation fails).
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum BearerTokenError {
    #[error("CSPRNG unavailable while generating bearer token: {0}")]
    Csprng(String),
}

/// Mint one per-launch MCP HTTP bearer token: 256 bits from
/// the system CSPRNG via [`Crypto`], serialised as 64
/// lowercase hex characters. Callers treat the returned
/// string as a secret: it is printed once to the operator at
/// transport startup and must never be logged at info level,
/// ledgered, or echoed in errors.
pub fn generate_bearer_token() -> Result<String, BearerTokenError> {
    let bytes = Crypto::new()
        .random_bytes(BEARER_TOKEN_BYTES)
        .map_err(|err| BearerTokenError::Csprng(err.to_string()))?;
    let mut token = String::with_capacity(bytes.len() * 2);
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for byte in bytes {
        token.push(HEX[(byte >> 4) as usize] as char);
        token.push(HEX[(byte & 0x0f) as usize] as char);
    }
    Ok(token)
}

/// Whether `presented` equals the expected bearer token,
/// compared without content-dependent early exit: the loop
/// always runs over the longer input (token length is not
/// secret — minted tokens are a fixed 64 hex characters) and
/// folds every byte difference plus the length difference
/// into one accumulator, so timing reveals nothing about how
/// many leading bytes matched.
#[must_use]
pub fn bearer_token_matches(presented: &[u8], expected: &[u8]) -> bool {
    let mut diff = presented.len() ^ expected.len();
    let longest = presented.len().max(expected.len());
    for index in 0..longest {
        let presented_byte = presented.get(index).copied().unwrap_or(0);
        let expected_byte = expected.get(index).copied().unwrap_or(0);
        diff |= usize::from(presented_byte ^ expected_byte);
    }
    diff == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    const TRUSTED: OriginTrust = OriginTrust::Trusted;
    const UNTRUSTED: OriginTrust = OriginTrust::Untrusted;

    #[test]
    fn enrolled_origin_is_trusted() {
        let operator = ["https://shop.example.org"];
        assert_eq!(
            classify(Some("https://shop.example.org"), None, &operator),
            TRUSTED
        );
        // A current origin carrying a path (the bridge passes
        // serialised origins, but a full URL must not break
        // derivation) denotes the same origin.
        assert_eq!(
            classify(Some("https://shop.example.org/cart?x=1"), None, &operator),
            TRUSTED
        );
    }

    #[test]
    fn enrolment_matching_normalises_case_and_default_ports() {
        let operator = ["https://shop.example.org"];
        assert_eq!(
            classify(Some("HTTPS://SHOP.EXAMPLE.ORG:443/"), None, &operator),
            TRUSTED
        );
        // Entries may carry a path or an explicit default port;
        // both still denote the enrolled origin.
        assert_eq!(
            classify(
                Some("https://shop.example.org"),
                None,
                &["https://shop.example.org:443/deep/page".to_string()]
            ),
            TRUSTED
        );
    }

    #[test]
    fn unenrolled_parseable_origin_is_untrusted() {
        let operator = ["https://shop.example.org"];
        assert_eq!(
            classify(Some("https://attacker.example"), None, &operator),
            UNTRUSTED
        );
        // An empty operator list enrols nothing.
        let none_enrolled: [&str; 0] = [];
        assert_eq!(
            classify(Some("https://shop.example.org"), None, &none_enrolled),
            UNTRUSTED
        );
        // Scheme downgrade and non-default ports are different
        // origins even on the enrolled host.
        assert_eq!(
            classify(Some("http://shop.example.org"), None, &operator),
            UNTRUSTED
        );
        assert_eq!(
            classify(Some("https://shop.example.org:8443"), None, &operator),
            UNTRUSTED
        );
    }

    #[test]
    fn unknown_opaque_and_unparseable_origins_fail_closed() {
        let operator = ["https://shop.example.org", "null"];
        for current in [
            None,
            Some(""),
            Some("not an origin"),
            Some("null"),
            Some("file:///etc/passwd"),
            Some("mailto:user@example.org"),
            Some("data:,payload"),
            Some("foo://shop.example.org/path"),
            Some("//shop.example.org/no-scheme"),
        ] {
            assert_eq!(
                classify(current, None, &operator),
                UNTRUSTED,
                "current origin {current:?} must fail closed"
            );
        }
        // Listing an unparseable entry enrols nothing, even
        // for the identical unparseable current origin.
        assert_eq!(
            classify(Some("not an origin"), None, &["not an origin"]),
            UNTRUSTED
        );
    }

    #[test]
    fn redirect_final_origin_governs_and_never_inherits() {
        let operator = ["https://mail.example.org"];
        let current = Some("https://mail.example.org");
        // Enrolled origin open-redirects to an unenrolled page:
        // the final origin is judged on its own (untrusted),
        // never on the requested origin's enrolment.
        assert_eq!(
            classify(
                current,
                Some("https://attacker.example/collect?data=x"),
                &operator
            ),
            UNTRUSTED
        );
        // A chain settling back on the enrolled origin (any
        // path, default port explicit) stays trusted.
        assert_eq!(
            classify(
                current,
                Some("https://mail.example.org:443/inbox"),
                &operator
            ),
            TRUSTED
        );
        // Content provenance is the final origin both ways: a
        // chain from an unenrolled request landing on enrolled
        // content derives trusted for that content.
        assert_eq!(
            classify(
                Some("https://attacker.example/start"),
                Some("https://mail.example.org/inbox"),
                &operator
            ),
            TRUSTED
        );
        // A supplied-but-unparseable or opaque final URL fails
        // closed; it must not fall back to current trust.
        for final_url in ["not a url", "", "mailto:user@example.org", "null"] {
            assert_eq!(
                classify(current, Some(final_url), &operator),
                UNTRUSTED,
                "redirect final {final_url:?} must fail closed"
            );
        }
        // No supplied final URL: the current origin governs.
        assert_eq!(classify(current, None, &operator), TRUSTED);
        // No current origin but a supplied final URL: the final
        // origin governs.
        assert_eq!(
            classify(None, Some("https://mail.example.org/"), &operator),
            TRUSTED
        );
        assert_eq!(
            classify(None, Some("https://attacker.example/"), &operator),
            UNTRUSTED
        );
    }

    #[test]
    fn bearer_tokens_are_256_bit_hex_and_match_in_full() {
        let first = generate_bearer_token().expect("generate token");
        let second = generate_bearer_token().expect("generate token");
        for token in [&first, &second] {
            assert_eq!(token.len(), 64, "256-bit token as hex: {token}");
            assert!(
                token
                    .chars()
                    .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()),
                "lowercase hex token: {token}"
            );
        }
        assert_ne!(first, second, "each launch mints an independent token");
        assert!(bearer_token_matches(first.as_bytes(), first.as_bytes()));
        assert!(!bearer_token_matches(second.as_bytes(), first.as_bytes()));
        // A one-hex-digit difference, a proper prefix, an
        // extension and the empty presentation all refuse, as
        // does comparing against a different expected value.
        let flipped = format!("{}0", &first[..63]);
        let flipped = if flipped == first {
            format!("{}1", &first[..63])
        } else {
            flipped
        };
        assert!(!bearer_token_matches(flipped.as_bytes(), first.as_bytes()));
        assert!(!bearer_token_matches(
            &first.as_bytes()[..32],
            first.as_bytes()
        ));
        assert!(!bearer_token_matches(b"", first.as_bytes()));
        assert!(!bearer_token_matches(first.as_bytes(), second.as_bytes()));
        assert!(bearer_token_matches(b"", b""));
        assert!(!bearer_token_matches(b"x", b""));
    }
}
