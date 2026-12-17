//! `Url` — the single-owner WHATWG URL type (ADR 0012).
//!
//! Parsing follows the WHATWG URL Standard §4 (the URL parser),
//! §3 (hosts: domain/IDNA via UTS #46, IPv4, IPv6, opaque hosts),
//! and §1.3 (percent-encode sets). Serialisation follows §4.5.
//! `URLSearchParams` lives in [`super::url_search_params`].
//!
//! Supported surface, deliberately subset-shaped where the spec
//! allows it without changing the result for ordinary inputs:
//!
//! - Absolute URLs with any scheme, and relative resolution
//!   against a base ([`Url::parse_with_base`]) including
//!   scheme-relative, absolute-path, query-only, fragment-only,
//!   empty, and merged-path references.
//! - Special schemes (`http`, `https`, `ws`, `wss`, `ftp`, `file`)
//!   with default-port elision and backslash-as-slash handling;
//!   `file:` host/path handling includes the Windows drive-letter
//!   normalisation. Generic `//authority` URLs for other schemes
//!   use opaque-host parsing.
//! - Cannot-be-a-base (opaque path) URLs such as `mailto:a@b` and
//!   `data:,x`.
//! - Hosts: UTS #46 domains through the `idna` crate (its
//!   `idna_adapter` ICU4X backend is pinned in the workspace
//!   table), spec IPv4 parsing (including the ends-in-a-number
//!   rule), spec IPv6 parsing, and opaque hosts.
//!
//! The parser is a structured equivalent of the spec state
//! machine for these cases rather than a transliteration of
//! every state. Validation-error reporting from the spec (the
//! non-fatal kind) is not surfaced: [`UrlParseError`] only
//! carries the failure outcomes.

use std::borrow::Cow;
use std::fmt;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::str::FromStr;

use idna::uts46::AsciiDenyList;

use crate::url_search_params::UrlSearchParams;

/// Why a URL failed to parse. Every variant is a spec *failure*
/// outcome rendered with the offending input.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum UrlParseError {
    /// The input has no scheme and no base to resolve against
    /// (or the base cannot be used for this reference).
    #[error("URL has no scheme and no usable base: {input:?}")]
    MissingScheme {
        /// The input that failed to parse.
        input: String,
    },
    /// The input begins with something that is not a valid scheme
    /// start for an absolute URL.
    #[error("invalid scheme in URL: {input:?}")]
    InvalidScheme {
        /// The input that failed to parse.
        input: String,
    },
    /// A special-scheme URL that requires a host has none.
    #[error("URL is missing a host: {input:?}")]
    MissingHost {
        /// The input that failed to parse.
        input: String,
    },
    /// The host text is not a valid domain, IPv4, IPv6, or opaque
    /// host (including an unclosed IPv6 bracket).
    #[error("invalid host in URL: {input:?}")]
    InvalidHost {
        /// The input that failed to parse.
        input: String,
    },
    /// The domain failed UTS #46 processing or contains a
    /// forbidden domain code point.
    #[error("invalid domain in URL {input:?}: {reason}")]
    InvalidDomain {
        /// The input that failed to parse.
        input: String,
        /// Human-readable reason from the IDNA layer (or the
        /// forbidden-code-point check).
        reason: String,
    },
    /// The port text is not a sequence of ASCII digits.
    #[error("invalid port in URL: {input:?}")]
    InvalidPort {
        /// The input that failed to parse.
        input: String,
    },
    /// The port number exceeds 65535.
    #[error("port out of range in URL: {input:?}")]
    PortOutOfRange {
        /// The input that failed to parse.
        input: String,
    },
}

/// A parsed host (WHATWG URL §3.1): a domain, an IP address, an
/// opaque host, or the empty host.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Host {
    /// A domain in ASCII form (lowercased, IDNA-processed).
    Domain(String),
    /// An IPv4 address.
    Ipv4(Ipv4Addr),
    /// An IPv6 address.
    Ipv6(Ipv6Addr),
    /// An opaque host: percent-encoded text from a non-special
    /// scheme authority.
    Opaque(String),
    /// The empty host (for example `file:///path`).
    Empty,
}

impl Host {
    /// Serialise the host per WHATWG URL §3.6: IPv6 addresses are
    /// bracketed; every other form is written as stored.
    #[must_use]
    pub fn serialise(&self) -> String {
        match self {
            Host::Domain(domain) => domain.clone(),
            Host::Ipv4(addr) => addr.to_string(),
            Host::Ipv6(addr) => format!("[{}]", serialise_ipv6(addr)),
            Host::Opaque(text) => text.clone(),
            Host::Empty => String::new(),
        }
    }

    /// True for the empty host.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        matches!(self, Host::Empty)
    }
}

/// Serialise an IPv6 address per the WHATWG IPv6 serializer
/// (§3.6): shortest lowercase hex pieces with the compressed
/// zero run chosen by the spec's compressed-piece-index
/// algorithm (the first *longest* run of zero pieces wins; runs
/// of one piece are never compressed). No dotted-quad tail is
/// emitted.
fn serialise_ipv6(addr: &Ipv6Addr) -> String {
    let pieces = addr.segments();
    // Find the compressed piece index, verbatim per spec: scan
    // every run, keeping the longest completed one (the first
    // longest wins, hence the strict `>` comparisons), and
    // finally compare against a run still open at the end.
    let mut longest_index: Option<usize> = None;
    let mut longest_size = 1usize;
    let mut found_index: Option<usize> = None;
    let mut found_size = 0usize;
    for (index, &piece) in pieces.iter().enumerate() {
        if piece != 0 {
            if found_size > longest_size {
                longest_index = found_index;
                longest_size = found_size;
            }
            found_index = None;
            found_size = 0;
        } else {
            if found_index.is_none() {
                found_index = Some(index);
            }
            found_size += 1;
        }
    }
    let compress = if found_size > longest_size {
        found_index
    } else {
        longest_index
    };

    let mut out = String::new();
    let mut ignore_zero = false;
    for (index, &piece) in pieces.iter().enumerate() {
        if ignore_zero && piece == 0 {
            continue;
        }
        if ignore_zero {
            ignore_zero = false;
        }
        if compress == Some(index) {
            out.push_str(if index == 0 { "::" } else { ":" });
            ignore_zero = true;
            continue;
        }
        out.push_str(&format!("{piece:x}"));
        if index != 7 {
            out.push(':');
        }
    }
    out
}

/// Internal path representation: either a list of segments (the
/// common case, serialised with a leading `/` per segment) or one
/// opaque string for a cannot-be-a-base URL.
#[derive(Debug, Clone, PartialEq, Eq)]
enum PathData {
    Segments(Vec<String>),
    Opaque(String),
}

impl PathData {
    fn serialised(&self) -> String {
        match self {
            PathData::Segments(segments) => {
                let mut out = String::new();
                for segment in segments {
                    out.push('/');
                    out.push_str(segment);
                }
                out
            }
            PathData::Opaque(text) => text.clone(),
        }
    }
}

/// A parsed URL: the single `Url` type owned by `spiral-core`
/// (ADR 0012). All other crates parse through this type; there is
/// no second minimal parser.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Url {
    scheme: String,
    username: String,
    password: String,
    host: Option<Host>,
    port: Option<u16>,
    path: PathData,
    query: Option<String>,
    fragment: Option<String>,
}

/// Default port for a special scheme (WHATWG URL §2.2/§4.3):
/// `http`/`ws` 80, `https`/`wss` 443, `ftp` 21; `file` and every
/// non-special scheme have none.
fn default_port(scheme: &str) -> Option<u16> {
    match scheme {
        "http" | "ws" => Some(80),
        "https" | "wss" => Some(443),
        "ftp" => Some(21),
        _ => None,
    }
}

/// True for the special schemes: `ftp`, `file`, `http`, `https`,
/// `ws`, `wss`.
fn is_special_scheme(scheme: &str) -> bool {
    scheme == "file" || default_port(scheme).is_some()
}

impl Url {
    /// Parse an absolute URL. Relative references without a base
    /// are a [`UrlParseError::MissingScheme`].
    ///
    /// # Errors
    ///
    /// Returns [`UrlParseError`] on any spec failure outcome:
    /// missing or invalid scheme, missing or invalid host, IDNA
    /// failure, or an invalid/out-of-range port.
    pub fn parse(input: &str) -> Result<Self, UrlParseError> {
        Self::parse_impl(input, None)
    }

    /// Parse `input` against `base` (WHATWG URL §4.4): absolute
    /// inputs ignore the base; relative references resolve per
    /// the relative states.
    ///
    /// # Errors
    ///
    /// As [`Url::parse`], plus [`UrlParseError::MissingScheme`]
    /// when the reference cannot be resolved against `base`
    /// (for example a path reference against a cannot-be-a-base
    /// URL such as `mailto:a@b`).
    pub fn parse_with_base(input: &str, base: &Url) -> Result<Self, UrlParseError> {
        Self::parse_impl(input, Some(base))
    }

    /// The scheme, lowercased (for example `"https"`).
    #[must_use]
    pub fn scheme(&self) -> &str {
        &self.scheme
    }

    /// The username, percent-encoded as parsed; empty when absent.
    #[must_use]
    pub fn username(&self) -> &str {
        &self.username
    }

    /// The password, percent-encoded as parsed; empty when absent
    /// or when no password was given.
    #[must_use]
    pub fn password(&self) -> &str {
        &self.password
    }

    /// The host, when the URL has an authority (or is a `file:`
    /// URL, whose host may be empty).
    #[must_use]
    pub fn host(&self) -> Option<&Host> {
        self.host.as_ref()
    }

    /// The serialised host (see [`Host::serialise`]), or `None`
    /// when the URL has no host.
    #[must_use]
    pub fn host_str(&self) -> Option<String> {
        self.host.as_ref().map(Host::serialise)
    }

    /// The port when explicitly present and not the scheme
    /// default; `None` when absent or elided as the default
    /// (WHATWG URL: the `port` getter is null in both cases).
    #[must_use]
    pub fn port(&self) -> Option<u16> {
        self.port
    }

    /// The port when explicit, else the scheme's known default
    /// port if it has one.
    #[must_use]
    pub fn port_or_known_default(&self) -> Option<u16> {
        self.port.or_else(|| default_port(&self.scheme))
    }

    /// The serialised path: `/a/b` for segment paths, the opaque
    /// text for a cannot-be-a-base URL, `/` for an authority URL
    /// with an empty path.
    #[must_use]
    pub fn path(&self) -> String {
        self.path.serialised()
    }

    /// The path segments, or `None` for a cannot-be-a-base URL.
    #[must_use]
    pub fn path_segments(&self) -> Option<&[String]> {
        match &self.path {
            PathData::Segments(segments) => Some(segments),
            PathData::Opaque(_) => None,
        }
    }

    /// The query, percent-encoded, without the leading `?`;
    /// `None` when the URL has no `?`.
    #[must_use]
    pub fn query(&self) -> Option<&str> {
        self.query.as_deref()
    }

    /// The fragment, percent-encoded, without the leading `#`;
    /// `None` when the URL has no `#`.
    #[must_use]
    pub fn fragment(&self) -> Option<&str> {
        self.fragment.as_deref()
    }

    /// True when the URL cannot be a base for relative
    /// resolution because its path is opaque (`mailto:a@b`,
    /// `data:,x` — WHATWG URL §4.1 "cannot-be-a-base-URL").
    #[must_use]
    pub fn cannot_be_a_base(&self) -> bool {
        matches!(self.path, PathData::Opaque(_))
    }

    /// The `URLSearchParams` parsed from this URL's query (an
    /// empty list when the URL has no query).
    #[must_use]
    pub fn search_params(&self) -> UrlSearchParams {
        UrlSearchParams::parse(self.query.as_deref().unwrap_or(""))
    }

    /// The serialised origin (WHATWG URL §4.7): a tuple origin
    /// `scheme://host[:port]` with the default port elided, but
    /// only for the tuple schemes `ftp`, `http`, `https`, `ws`,
    /// and `wss`. Every other scheme — including non-special
    /// schemes that carry a host (`foo://h/`) and `file:` — has
    /// an opaque origin and serialises as `"null"`, as do URLs
    /// without a host.
    #[must_use]
    pub fn serialised_origin(&self) -> String {
        if !matches!(
            self.scheme.as_str(),
            "ftp" | "http" | "https" | "ws" | "wss"
        ) {
            return "null".to_string();
        }
        match &self.host {
            None => "null".to_string(),
            Some(host) if host.is_empty() => "null".to_string(),
            Some(host) => {
                let mut out = format!("{}://{}", self.scheme, host.serialise());
                if let Some(port) = self.port {
                    out.push(':');
                    out.push_str(&port.to_string());
                }
                out
            }
        }
    }

    /// True when this is a special-scheme URL (`http`, `https`,
    /// `ws`, `wss`, `ftp`, `file`).
    #[must_use]
    pub fn is_special_scheme(&self) -> bool {
        is_special_scheme(&self.scheme)
    }

    /// Serialise the whole URL (WHATWG URL §4.5). Equivalent to
    /// the `Display` output.
    #[must_use]
    pub fn as_str(&self) -> String {
        self.serialise()
    }

    fn serialise(&self) -> String {
        let mut out = String::new();
        out.push_str(&self.scheme);
        out.push(':');
        match &self.host {
            Some(host) => {
                out.push_str("//");
                if !self.username.is_empty() || !self.password.is_empty() {
                    out.push_str(&self.username);
                    if !self.password.is_empty() {
                        out.push(':');
                        out.push_str(&self.password);
                    }
                    out.push('@');
                }
                out.push_str(&host.serialise());
                if let Some(port) = self.port {
                    out.push(':');
                    out.push_str(&port.to_string());
                }
            }
            None => {
                // Serializer rule: a null host whose path starts
                // with an empty segment needs the "/." prefix so
                // the result cannot be re-read as an authority.
                if let PathData::Segments(segments) = &self.path {
                    if segments.len() > 1 && segments[0].is_empty() {
                        out.push_str("/.");
                    }
                }
            }
        }
        out.push_str(&self.path.serialised());
        if let Some(query) = &self.query {
            out.push('?');
            out.push_str(query);
        }
        if let Some(fragment) = &self.fragment {
            out.push('#');
            out.push_str(fragment);
        }
        out
    }

    fn parse_impl(input: &str, base: Option<&Url>) -> Result<Self, UrlParseError> {
        let cleaned = preprocess(input);
        match scan_scheme(&cleaned) {
            Some((scheme, after_colon)) => {
                let rest = &cleaned[after_colon..];
                if scheme == "file" {
                    parse_file_url(&scheme, rest, base, input)
                } else if is_special_scheme(&scheme) {
                    // Scheme state rule 6 (WHATWG URL §4.4): a
                    // special scheme equal to the base's scheme
                    // goes through the special-relative-or-
                    // authority state, so `https:foo` against an
                    // https base resolves relatively instead of
                    // naming a new host `foo`.
                    if let Some(base) = base.filter(|b| b.scheme == scheme) {
                        parse_special_relative_or_authority(&scheme, rest, base, input)
                    } else {
                        parse_special_url(&scheme, rest, input)
                    }
                } else if let Some(after_slashes) = rest.strip_prefix("//") {
                    parse_authority_url(&scheme, after_slashes, false, input)
                } else if rest.starts_with('/') {
                    parse_path_absolute(&scheme, rest, input)
                } else {
                    parse_opaque_path_url(&scheme, rest, input)
                }
            }
            None => match base {
                Some(base) => parse_relative(&cleaned, base, input),
                None => Err(UrlParseError::MissingScheme {
                    input: input.to_string(),
                }),
            },
        }
    }
}

impl fmt::Display for Url {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.serialise())
    }
}

impl FromStr for Url {
    type Err = UrlParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

// ---------------------------------------------------------------------------
// Preprocessing and scheme scanning
// ---------------------------------------------------------------------------

/// Spec input preprocessing for the URL parser: remove every
/// ASCII tab, LF, and CR, then strip leading and trailing C0
/// controls or spaces.
fn preprocess(input: &str) -> String {
    let without_tabs_and_newlines: String = input
        .chars()
        .filter(|c| !matches!(c, '\t' | '\n' | '\r'))
        .collect();
    without_tabs_and_newlines
        .trim_matches(|c: char| c <= ' ')
        .to_string()
}

/// Scan a scheme at the start of `input`: an ASCII alpha followed
/// by alphanumerics, `+`, `-`, or `.`, terminated by `:`. Returns
/// the lowercased scheme and the byte index just past the colon.
fn scan_scheme(input: &str) -> Option<(String, usize)> {
    let bytes = input.as_bytes();
    if bytes.is_empty() || !bytes[0].is_ascii_alphabetic() {
        return None;
    }
    for (i, &b) in bytes.iter().enumerate().skip(1) {
        match b {
            b':' => return Some((input[..i].to_ascii_lowercase(), i + 1)),
            b'+' | b'-' | b'.' => {}
            _ if b.is_ascii_alphanumeric() => {}
            _ => return None,
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Percent encoding and decoding (WHATWG URL §1.3)
// ---------------------------------------------------------------------------

/// Hex digit value for an ASCII byte, or `None`.
fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        _ => None,
    }
}

/// Percent-decode a byte sequence (§1.3): `%XX` sequences decode,
/// a `%` not followed by two hex digits passes through.
pub(crate) fn percent_decode_bytes(input: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(input.len());
    let mut i = 0;
    while i < input.len() {
        let decoded = if input[i] == b'%' && i + 2 < input.len() {
            match (hex_value(input[i + 1]), hex_value(input[i + 2])) {
                (Some(hi), Some(lo)) => Some((hi << 4) | lo),
                _ => None,
            }
        } else {
            None
        };
        match decoded {
            Some(byte) => {
                out.push(byte);
                i += 3;
            }
            None => {
                out.push(input[i]);
                i += 1;
            }
        }
    }
    out
}

/// The C0 control percent-encode set: C0 controls and everything
/// above U+007E.
fn in_c0_set(c: char) -> bool {
    (c as u32) < 0x20 || (c as u32) > 0x7e
}

fn in_fragment_set(c: char) -> bool {
    in_c0_set(c) || matches!(c, ' ' | '"' | '<' | '>' | '`')
}

fn in_query_set(c: char) -> bool {
    in_c0_set(c) || matches!(c, ' ' | '"' | '#' | '<' | '>')
}

fn in_special_query_set(c: char) -> bool {
    in_query_set(c) || c == '\''
}

fn in_path_set(c: char) -> bool {
    in_query_set(c) || matches!(c, '?' | '^' | '`' | '{' | '}')
}

fn in_userinfo_set(c: char) -> bool {
    in_path_set(c) || matches!(c, '/' | ':' | ';' | '=' | '@' | '[' | '\\' | ']' | '|')
}

/// UTF-8 percent-encode a string, encoding exactly the code
/// points the given set predicate accepts. Existing `%XX`
/// sequences survive because `%` is in none of the parser sets.
fn utf8_percent_encode(input: &str, in_set: fn(char) -> bool) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(input.len());
    let mut buf = [0u8; 4];
    for c in input.chars() {
        if in_set(c) {
            for &byte in c.encode_utf8(&mut buf).as_bytes() {
                out.push('%');
                out.push(HEX[(byte >> 4) as usize] as char);
                out.push(HEX[(byte & 0x0F) as usize] as char);
            }
        } else {
            out.push(c);
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Query/fragment/path splitting
// ---------------------------------------------------------------------------

/// Split a remaining input tail into `(path, query, fragment)`
/// raw pieces. The fragment is everything after the first `#`;
/// the query is everything after the first `?` before it.
fn split_query_fragment(rest: &str) -> (&str, Option<&str>, Option<&str>) {
    let (before_fragment, fragment) = match rest.find('#') {
        Some(hash) => (&rest[..hash], Some(&rest[hash + 1..])),
        None => (rest, None),
    };
    match before_fragment.find('?') {
        Some(q) => (
            &before_fragment[..q],
            Some(&before_fragment[q + 1..]),
            fragment,
        ),
        None => (before_fragment, None, fragment),
    }
}

/// Encode a raw query with the query set for special schemes or
/// the plain query set otherwise.
fn encode_query(raw: &str, special: bool) -> String {
    if special {
        utf8_percent_encode(raw, in_special_query_set)
    } else {
        utf8_percent_encode(raw, in_query_set)
    }
}

fn encode_fragment(raw: &str) -> String {
    utf8_percent_encode(raw, in_fragment_set)
}

// ---------------------------------------------------------------------------
// Path segment processing (WHATWG URL §4.4 path states)
// ---------------------------------------------------------------------------

fn is_single_dot_segment(segment: &str) -> bool {
    segment == "." || segment.eq_ignore_ascii_case("%2e")
}

fn is_double_dot_segment(segment: &str) -> bool {
    segment.eq_ignore_ascii_case("..")
        || segment.eq_ignore_ascii_case(".%2e")
        || segment.eq_ignore_ascii_case("%2e.")
        || segment.eq_ignore_ascii_case("%2e%2e")
}

/// True for a Windows drive letter segment prefix: an ASCII
/// alpha followed by `:` or `|` at the start of `text`.
fn starts_with_windows_drive_letter(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && matches!(bytes[1], b':' | b'|')
}

/// Shorten a path (§4.4): drop the last segment, except that a
/// `file:` path never drops its leading Windows drive letter.
fn shorten_path(segments: &mut Vec<String>, scheme: &str) {
    if scheme == "file" && segments.len() == 1 && starts_with_windows_drive_letter(&segments[0]) {
        return;
    }
    segments.pop();
}

/// Process raw path text into `existing` segments: one leading
/// delimiter (the `/` or, for special schemes, `\` that opened
/// the path) is consumed, the rest splits on delimiters, dot
/// segments resolve per spec, and ordinary segments are
/// percent-encoded with the path set.
fn process_path_segments(raw: &str, existing: &mut Vec<String>, scheme: &str, special: bool) {
    let bytes = raw.as_bytes();
    let body = if !bytes.is_empty() && (bytes[0] == b'/' || (special && bytes[0] == b'\\')) {
        &raw[1..]
    } else {
        raw
    };
    let owned: Cow<'_, str> = if special {
        Cow::Owned(body.replace('\\', "/"))
    } else {
        Cow::Borrowed(body)
    };
    let raw_segments: Vec<&str> = owned.split('/').collect();
    let last_index = raw_segments.len() - 1;
    for (i, segment) in raw_segments.iter().enumerate() {
        let is_last = i == last_index;
        if is_double_dot_segment(segment) {
            shorten_path(existing, scheme);
            if is_last {
                existing.push(String::new());
            }
        } else if is_single_dot_segment(segment) {
            if is_last {
                existing.push(String::new());
            }
        } else {
            existing.push(utf8_percent_encode(segment, in_path_set));
        }
    }
}

/// Build a URL whose path part is taken from `raw_path` against
/// an empty segment list (absolute paths and authority URLs).
fn segments_from_raw_path(raw_path: &str, scheme: &str, special: bool) -> Vec<String> {
    let mut segments = Vec::new();
    process_path_segments(raw_path, &mut segments, scheme, special);
    segments
}

// ---------------------------------------------------------------------------
// Authority parsing (WHATWG URL §4.4 authority/host/port states)
// ---------------------------------------------------------------------------

struct Authority {
    username: String,
    password: String,
    host: Host,
    port: Option<u16>,
}

/// The byte index where an authority ends: the first `/`, a `\`
/// for special schemes, `?`, or `#`.
fn authority_end(rest: &str, special: bool) -> usize {
    rest.find(|c| c == '/' || c == '?' || c == '#' || (special && c == '\\'))
        .unwrap_or(rest.len())
}

/// Parse a port substring. Empty means no port; non-digits are
/// invalid; values above 65535 are out of range; the scheme
/// default elides to `None`.
fn parse_port(
    port_str: Option<&str>,
    scheme: &str,
    original_input: &str,
) -> Result<Option<u16>, UrlParseError> {
    let Some(port_str) = port_str else {
        return Ok(None);
    };
    if port_str.is_empty() {
        return Ok(None);
    }
    if !port_str.bytes().all(|b| b.is_ascii_digit()) {
        return Err(UrlParseError::InvalidPort {
            input: original_input.to_string(),
        });
    }
    let mut value: u32 = 0;
    for digit in port_str.bytes() {
        value = value
            .saturating_mul(10)
            .saturating_add(u32::from(digit - b'0'));
    }
    if value > 65535 {
        return Err(UrlParseError::PortOutOfRange {
            input: original_input.to_string(),
        });
    }
    let port = value as u16;
    if default_port(scheme) == Some(port) {
        Ok(None)
    } else {
        Ok(Some(port))
    }
}

/// Parse one authority string (`[userinfo@]host[:port]`).
fn parse_authority(
    authority: &str,
    scheme: &str,
    special: bool,
    original_input: &str,
) -> Result<Authority, UrlParseError> {
    let (userinfo, hostport) = match authority.rfind('@') {
        Some(at) => (&authority[..at], &authority[at + 1..]),
        None => ("", authority),
    };
    let (username, password) = match userinfo.find(':') {
        Some(colon) => (
            utf8_percent_encode(&userinfo[..colon], in_userinfo_set),
            utf8_percent_encode(&userinfo[colon + 1..], in_userinfo_set),
        ),
        None => (
            utf8_percent_encode(userinfo, in_userinfo_set),
            String::new(),
        ),
    };

    let (host, port_str) = if let Some(after_open) = hostport.strip_prefix('[') {
        let Some(close) = after_open.find(']') else {
            return Err(UrlParseError::InvalidHost {
                input: original_input.to_string(),
            });
        };
        let bracketed = &hostport[..close + 2];
        let host = parse_host(bracketed, !special, original_input)?;
        let after = &hostport[close + 2..];
        let port_str = if after.is_empty() {
            None
        } else if let Some(port) = after.strip_prefix(':') {
            Some(port)
        } else {
            return Err(UrlParseError::InvalidHost {
                input: original_input.to_string(),
            });
        };
        (host, port_str)
    } else {
        let (host_input, port_str) = match hostport.find(':') {
            Some(colon) => (&hostport[..colon], Some(&hostport[colon + 1..])),
            None => (hostport, None),
        };
        let host = if host_input.is_empty() {
            if special {
                return Err(UrlParseError::MissingHost {
                    input: original_input.to_string(),
                });
            }
            Host::Empty
        } else {
            parse_host(host_input, !special, original_input)?
        };
        (host, port_str)
    };

    let port = parse_port(port_str, scheme, original_input)?;
    Ok(Authority {
        username,
        password,
        host,
        port,
    })
}

/// Parse `scheme://authority/path` tails (generic and special
/// authority URLs share this once the slashes are consumed).
fn parse_authority_url(
    scheme: &str,
    rest: &str,
    special: bool,
    original_input: &str,
) -> Result<Url, UrlParseError> {
    let end = authority_end(rest, special);
    let authority = parse_authority(&rest[..end], scheme, special, original_input)?;
    let (raw_path, raw_query, raw_fragment) = split_query_fragment(&rest[end..]);
    Ok(Url {
        scheme: scheme.to_string(),
        username: authority.username,
        password: authority.password,
        host: Some(authority.host),
        port: authority.port,
        path: PathData::Segments(segments_from_raw_path(raw_path, scheme, special)),
        query: raw_query.map(|q| encode_query(q, special)),
        fragment: raw_fragment.map(encode_fragment),
    })
}

/// Special-scheme absolute URLs (`http:`, `https:`, …): the
/// authority slashes are skipped leniently, matching the spec's
/// special-authority-ignore-slashes behaviour for missing
/// slashes (`https:example.org` parses with host `example.org`).
fn parse_special_url(scheme: &str, rest: &str, original_input: &str) -> Result<Url, UrlParseError> {
    let rest = rest.trim_start_matches(['/', '\\']);
    parse_authority_url(scheme, rest, true, original_input)
}

/// The special-relative-or-authority state (§4.4), entered when
/// a special scheme equals the base scheme: two leading
/// delimiters (`/`, or `\` for special schemes, in any mix)
/// open an authority with slashes ignored; anything else
/// (a single delimiter, a relative path, `?`/`#`-only, or the
/// empty rest) resolves through the relative states against
/// the base, keeping its authority.
fn parse_special_relative_or_authority(
    scheme: &str,
    rest: &str,
    base: &Url,
    original_input: &str,
) -> Result<Url, UrlParseError> {
    let bytes = rest.as_bytes();
    let is_delimiter = |b: u8| b == b'/' || b == b'\\';
    if bytes.len() >= 2 && is_delimiter(bytes[0]) && is_delimiter(bytes[1]) {
        let trimmed = rest.trim_start_matches(['/', '\\']);
        return parse_authority_url(scheme, trimmed, true, original_input);
    }
    parse_relative(rest, base, original_input)
}

/// Non-special scheme with a path starting `/` but no authority
/// (`foo:/x`): no host, segment path.
fn parse_path_absolute(
    scheme: &str,
    rest: &str,
    _original_input: &str,
) -> Result<Url, UrlParseError> {
    let (raw_path, raw_query, raw_fragment) = split_query_fragment(rest);
    Ok(Url {
        scheme: scheme.to_string(),
        username: String::new(),
        password: String::new(),
        host: None,
        port: None,
        path: PathData::Segments(segments_from_raw_path(raw_path, scheme, false)),
        query: raw_query.map(|q| encode_query(q, false)),
        fragment: raw_fragment.map(encode_fragment),
    })
}

/// Encode an opaque path per the opaque path state (§4.4):
/// UTF-8 percent-encode with the C0 control set (so `"`, `<`,
/// `>`, and `` ` `` pass through literally), except that a
/// space becomes `%20` exactly when the following code point
/// is `?` or `#`. Since `?`/`#` split the path from the query
/// and fragment before this runs, the only space that can be
/// so followed is the path's last code point when a query or
/// fragment follows it; `delimiter_follows` carries that.
fn encode_opaque_path(raw_path: &str, delimiter_follows: bool) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(raw_path.len());
    let mut buf = [0u8; 4];
    let char_count = raw_path.chars().count();
    for (index, c) in raw_path.chars().enumerate() {
        if c == ' ' {
            if index + 1 == char_count && delimiter_follows {
                out.push_str("%20");
            } else {
                out.push(' ');
            }
        } else if in_c0_set(c) {
            for &byte in c.encode_utf8(&mut buf).as_bytes() {
                out.push('%');
                out.push(HEX[(byte >> 4) as usize] as char);
                out.push(HEX[(byte & 0x0F) as usize] as char);
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Cannot-be-a-base URLs (`mailto:user@example`, `data:,x`): the
/// path is one opaque string encoded per the opaque path state.
fn parse_opaque_path_url(
    scheme: &str,
    rest: &str,
    _original_input: &str,
) -> Result<Url, UrlParseError> {
    let (raw_path, raw_query, raw_fragment) = split_query_fragment(rest);
    let delimiter_follows = raw_query.is_some() || raw_fragment.is_some();
    Ok(Url {
        scheme: scheme.to_string(),
        username: String::new(),
        password: String::new(),
        host: None,
        port: None,
        path: PathData::Opaque(encode_opaque_path(raw_path, delimiter_follows)),
        query: raw_query.map(|q| encode_query(q, false)),
        fragment: raw_fragment.map(encode_fragment),
    })
}

// ---------------------------------------------------------------------------
// file: URLs (WHATWG URL §4.4 file states, drive-letter subset)
// ---------------------------------------------------------------------------

/// Normalise a leading Windows drive-letter segment: `c|` and
/// `c:` both serialise with `:`.
fn normalise_drive_letter_segment(segments: &mut [String]) {
    if let Some(first) = segments.first_mut() {
        let bytes = first.as_bytes();
        if bytes.len() == 2 && bytes[0].is_ascii_alphabetic() && matches!(bytes[1], b':' | b'|') {
            first.replace_range(1..2, ":");
        }
    }
}

/// True for a normalised Windows drive letter segment: an
/// ASCII alpha followed by `:` (the serialised form).
fn is_normalised_windows_drive_letter(segment: &str) -> bool {
    let bytes = segment.as_bytes();
    bytes.len() == 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

fn parse_file_url(
    scheme: &str,
    rest: &str,
    base: Option<&Url>,
    original_input: &str,
) -> Result<Url, UrlParseError> {
    let leading_slashes = rest
        .bytes()
        .take_while(|b| *b == b'/' || *b == b'\\')
        .count();

    if leading_slashes >= 2 {
        // `file://host/path`: exactly two slashes open the file
        // host state, which takes the authority text whole — no
        // userinfo or port grammar. A third slash therefore
        // means an empty host (`file:///x`). A Windows drive
        // letter in the host slot instead opens the path
        // (`file://c:/x` reads as `file:///c:/x`).
        let trimmed = &rest[2..];
        let end = authority_end(trimmed, true);
        let authority_text = &trimmed[..end];
        let remainder = &trimmed[end..];
        let (host, raw_path_owned): (Host, String) = if authority_text.is_empty() {
            (Host::Empty, remainder.to_string())
        } else if starts_with_windows_drive_letter(authority_text) && authority_text.len() == 2 {
            let mut synthetic = String::with_capacity(authority_text.len() + remainder.len() + 1);
            synthetic.push('/');
            synthetic.push_str(authority_text);
            synthetic.push_str(remainder);
            (Host::Empty, synthetic)
        } else {
            // File host state (§4.4): a `localhost` host (after
            // host parsing, so case-folded) becomes the empty
            // host — `file://localhost/x` is `file:///x`.
            let parsed_host = parse_host(authority_text, false, original_input)?;
            let host = match parsed_host {
                Host::Domain(domain) if domain == "localhost" => Host::Empty,
                other => other,
            };
            (host, remainder.to_string())
        };
        let (raw_path, raw_query, raw_fragment) = split_query_fragment(&raw_path_owned);
        let mut segments = segments_from_raw_path(raw_path, scheme, true);
        normalise_drive_letter_segment(&mut segments);
        return Ok(Url {
            scheme: scheme.to_string(),
            username: String::new(),
            password: String::new(),
            host: Some(host),
            port: None,
            path: PathData::Segments(segments),
            query: raw_query.map(|q| encode_query(q, true)),
            fragment: raw_fragment.map(encode_fragment),
        });
    }

    if leading_slashes == 1 {
        // `file:/path` (file slash state, §4.4): against a
        // `file:` base the base's host is kept, and the base's
        // leading Windows drive letter segment is prepended
        // unless the input itself starts with a drive letter
        // (`file:/foo` against `file:///c:/a/b` is
        // `file:///c:/foo`). Without a file base the host is
        // empty and the path is absolute.
        let (raw_path, raw_query, raw_fragment) = split_query_fragment(rest);
        let mut segments: Vec<String> = Vec::new();
        let host = match base.filter(|b| b.scheme == "file") {
            Some(base) => {
                let after_slash = &rest[1..];
                if !starts_with_windows_drive_letter(after_slash) {
                    if let PathData::Segments(base_segments) = &base.path {
                        if let Some(first) = base_segments.first() {
                            if is_normalised_windows_drive_letter(first) {
                                segments.push(first.clone());
                            }
                        }
                    }
                }
                base.host.clone().unwrap_or(Host::Empty)
            }
            None => Host::Empty,
        };
        process_path_segments(raw_path, &mut segments, scheme, true);
        normalise_drive_letter_segment(&mut segments);
        return Ok(Url {
            scheme: scheme.to_string(),
            username: String::new(),
            password: String::new(),
            host: Some(host),
            port: None,
            path: PathData::Segments(segments),
            query: raw_query.map(|q| encode_query(q, true)),
            fragment: raw_fragment.map(encode_fragment),
        });
    }

    // No leading slash: `file:path`, `file:c:/path`, or — against
    // a `file:` base — the file state (§4.4), where the base's
    // host is kept even for a drive-letter path.
    if starts_with_windows_drive_letter(rest) {
        let synthetic = format!("/{rest}");
        let (raw_path, raw_query, raw_fragment) = split_query_fragment(&synthetic);
        let mut segments = segments_from_raw_path(raw_path, scheme, true);
        normalise_drive_letter_segment(&mut segments);
        let host = match base.filter(|b| b.scheme == "file") {
            Some(base) => base.host.clone().unwrap_or(Host::Empty),
            None => Host::Empty,
        };
        return Ok(Url {
            scheme: scheme.to_string(),
            username: String::new(),
            password: String::new(),
            host: Some(host),
            port: None,
            path: PathData::Segments(segments),
            query: raw_query.map(|q| encode_query(q, true)),
            fragment: raw_fragment.map(encode_fragment),
        });
    }

    if let Some(base) = base.filter(|b| b.scheme == "file") {
        // File state against a `file:` base (§4.4): start from
        // the base's host, path, and query. The empty rest
        // keeps path and query (fragment dropped); `?` replaces
        // only the query; `#` only the fragment; anything else
        // drops the query, shortens the path, and resolves as a
        // merged relative path (`file:foo`, `file:../foo`).
        let mut result = base.clone();
        if rest.is_empty() {
            result.fragment = None;
            return Ok(result);
        }
        if let Some(query_and_fragment) = rest.strip_prefix('?') {
            let (raw_query, raw_fragment) = match query_and_fragment.find('#') {
                Some(hash) => (
                    &query_and_fragment[..hash],
                    Some(&query_and_fragment[hash + 1..]),
                ),
                None => (query_and_fragment, None),
            };
            result.query = Some(encode_query(raw_query, true));
            result.fragment = raw_fragment.map(encode_fragment);
            return Ok(result);
        }
        if let Some(fragment) = rest.strip_prefix('#') {
            result.fragment = Some(encode_fragment(fragment));
            return Ok(result);
        }
        let (raw_path, raw_query, raw_fragment) = split_query_fragment(rest);
        let mut segments = match &base.path {
            PathData::Segments(base_segments) => {
                let mut kept = base_segments.clone();
                shorten_path(&mut kept, scheme);
                kept
            }
            PathData::Opaque(_) => Vec::new(),
        };
        process_path_segments(raw_path, &mut segments, scheme, true);
        normalise_drive_letter_segment(&mut segments);
        result.path = PathData::Segments(segments);
        result.query = raw_query.map(|q| encode_query(q, true));
        result.fragment = raw_fragment.map(encode_fragment);
        return Ok(result);
    }

    let (raw_path, raw_query, raw_fragment) = split_query_fragment(rest);
    let mut segments = Vec::new();
    process_path_segments(raw_path, &mut segments, scheme, true);
    normalise_drive_letter_segment(&mut segments);
    Ok(Url {
        scheme: scheme.to_string(),
        username: String::new(),
        password: String::new(),
        host: Some(Host::Empty),
        port: None,
        path: PathData::Segments(segments),
        query: raw_query.map(|q| encode_query(q, true)),
        fragment: raw_fragment.map(encode_fragment),
    })
}

// ---------------------------------------------------------------------------
// Relative resolution (WHATWG URL §4.4 relative states)
// ---------------------------------------------------------------------------

fn parse_relative(cleaned: &str, base: &Url, original_input: &str) -> Result<Url, UrlParseError> {
    let special = base.is_special_scheme();

    if base.cannot_be_a_base() {
        if let Some(fragment) = cleaned.strip_prefix('#') {
            let mut result = base.clone();
            result.fragment = Some(encode_fragment(fragment));
            return Ok(result);
        }
        return Err(UrlParseError::MissingScheme {
            input: original_input.to_string(),
        });
    }

    // No-scheme state (§4.4): a reference against a `file:`
    // base goes through the file state, not the relative
    // states — `//host/foo` opens the file host state and
    // `/foo` keeps the base host (and drive letter).
    if base.scheme == "file" {
        return parse_file_url("file", cleaned, Some(base), original_input);
    }

    let bytes = cleaned.as_bytes();
    let starts_with_double_slash = bytes.len() >= 2
        && bytes[0] == b'/'
        && (bytes[1] == b'/' || (special && bytes[1] == b'\\'));
    let starts_with_slash =
        !bytes.is_empty() && (bytes[0] == b'/' || (special && bytes[0] == b'\\'));

    if starts_with_double_slash {
        let rest = if special {
            cleaned.trim_start_matches(['/', '\\'])
        } else {
            &cleaned[2..]
        };
        return parse_authority_url(&base.scheme, rest, special, original_input);
    }

    if starts_with_slash {
        let (raw_path, raw_query, raw_fragment) = split_query_fragment(cleaned);
        let mut result = base.clone();
        result.path = PathData::Segments(segments_from_raw_path(raw_path, &base.scheme, special));
        result.query = raw_query.map(|q| encode_query(q, special));
        result.fragment = raw_fragment.map(encode_fragment);
        return Ok(result);
    }

    if let Some(query_and_fragment) = cleaned.strip_prefix('?') {
        let (raw_query, raw_fragment) = match query_and_fragment.find('#') {
            Some(hash) => (
                &query_and_fragment[..hash],
                Some(&query_and_fragment[hash + 1..]),
            ),
            None => (query_and_fragment, None),
        };
        let mut result = base.clone();
        result.query = Some(encode_query(raw_query, special));
        result.fragment = raw_fragment.map(encode_fragment);
        return Ok(result);
    }

    if let Some(fragment) = cleaned.strip_prefix('#') {
        let mut result = base.clone();
        result.fragment = Some(encode_fragment(fragment));
        return Ok(result);
    }

    if cleaned.is_empty() {
        let mut result = base.clone();
        result.fragment = None;
        return Ok(result);
    }

    // Merged relative path: base segments without the last, then
    // the reference's own segments.
    let (raw_path, raw_query, raw_fragment) = split_query_fragment(cleaned);
    let mut segments = match &base.path {
        PathData::Segments(base_segments) => {
            let mut kept = base_segments.clone();
            kept.pop();
            kept
        }
        PathData::Opaque(_) => Vec::new(),
    };
    process_path_segments(raw_path, &mut segments, &base.scheme, special);
    let mut result = base.clone();
    result.path = PathData::Segments(segments);
    result.query = raw_query.map(|q| encode_query(q, special));
    result.fragment = raw_fragment.map(encode_fragment);
    Ok(result)
}

// ---------------------------------------------------------------------------
// Host parsing (WHATWG URL §3.5)
// ---------------------------------------------------------------------------

fn is_forbidden_host_code_point(c: char) -> bool {
    matches!(
        c,
        '\u{00}'
            | '\t'
            | '\n'
            | '\r'
            | ' '
            | '#'
            | '/'
            | ':'
            | '<'
            | '>'
            | '?'
            | '@'
            | '['
            | '\\'
            | ']'
            | '^'
            | '|'
    )
}

fn is_forbidden_domain_code_point(c: char) -> bool {
    (c as u32) < 0x20
        || c == '\u{7f}'
        || matches!(
            c,
            ' ' | '#' | '%' | '/' | ':' | '<' | '>' | '?' | '@' | '[' | '\\' | ']' | '^' | '|'
        )
}

/// Parse a host string per §3.5. `is_opaque` selects opaque-host
/// parsing for non-special schemes (bracketed IPv6 is recognised
/// first either way).
fn parse_host(input: &str, is_opaque: bool, original_input: &str) -> Result<Host, UrlParseError> {
    if let Some(inner) = input.strip_prefix('[') {
        let Some(inner) = inner.strip_suffix(']') else {
            return Err(UrlParseError::InvalidHost {
                input: original_input.to_string(),
            });
        };
        return parse_ipv6(inner)
            .map(Host::Ipv6)
            .ok_or_else(|| UrlParseError::InvalidHost {
                input: original_input.to_string(),
            });
    }

    if is_opaque {
        if input.chars().any(is_forbidden_host_code_point) {
            return Err(UrlParseError::InvalidHost {
                input: original_input.to_string(),
            });
        }
        return Ok(Host::Opaque(utf8_percent_encode(input, in_c0_set)));
    }

    // Domain: percent-decode, UTF-8 decode (or fail), then the
    // domain parser with beStrict=false.
    let decoded_bytes = percent_decode_bytes(input.as_bytes());
    let domain = String::from_utf8(decoded_bytes).map_err(|_| UrlParseError::InvalidDomain {
        input: original_input.to_string(),
        reason: "host is not valid UTF-8 after percent-decoding".to_string(),
    })?;
    let ascii_domain =
        domain_to_ascii_lenient(&domain).map_err(|reason| UrlParseError::InvalidDomain {
            input: original_input.to_string(),
            reason,
        })?;
    if ascii_domain.is_empty() {
        return Err(UrlParseError::InvalidDomain {
            input: original_input.to_string(),
            reason: "domain is empty".to_string(),
        });
    }
    if let Some(bad) = ascii_domain
        .chars()
        .find(|c| is_forbidden_domain_code_point(*c))
    {
        return Err(UrlParseError::InvalidDomain {
            input: original_input.to_string(),
            reason: format!("domain contains forbidden code point U+{:04X}", bad as u32),
        });
    }
    if ends_in_a_number(&ascii_domain) {
        return parse_ipv4(&ascii_domain).map(Host::Ipv4).ok_or_else(|| {
            UrlParseError::InvalidHost {
                input: original_input.to_string(),
            }
        });
    }
    Ok(Host::Domain(ascii_domain))
}

/// The domain-to-ASCII algorithm with `beStrict = false`
/// (WHATWG URL §3.3): pure-ASCII domains are lowercased
/// regardless of UTS #46 validity (so odd-but-ASCII input such
/// as an invalid punycode label survives, per spec); non-ASCII
/// domains go through UTS #46 `ToASCII` with the URL
/// forbidden-code-point deny list, `CheckHyphens` off, and DNS
/// length verification off. The Unicode backend is
/// `idna_adapter` (ICU4X), pinned alongside `idna` in the
/// workspace table (ADR 0012); naming it here is unnecessary
/// because the `idna` crate links that exact backend version.
fn domain_to_ascii_lenient(domain: &str) -> Result<String, String> {
    if domain.is_ascii() {
        return Ok(domain.to_ascii_lowercase());
    }
    idna::domain_to_ascii_cow(domain.as_bytes(), AsciiDenyList::URL)
        .map(|cow| cow.into_owned())
        .map_err(|e| e.to_string())
}

/// The ends-in-a-number checker (§3.5).
fn ends_in_a_number(input: &str) -> bool {
    let mut parts: Vec<&str> = input.split('.').collect();
    if parts.last() == Some(&"") {
        parts.pop();
    }
    let Some(last) = parts.last() else {
        return false;
    };
    if !last.is_empty() && last.bytes().all(|b| b.is_ascii_digit()) {
        return true;
    }
    parse_ipv4_number(last).is_some()
}

/// The IPv4 number parser (§3.5): returns `(value, non_decimal)`
/// or `None` on failure. `0x` prefixes mean hexadecimal, a
/// leading `0` means octal, otherwise decimal. Overflow
/// saturates — every caller range-checks, so saturation still
/// fails closed.
fn parse_ipv4_number(input: &str) -> Option<(u64, bool)> {
    if input.is_empty() {
        return None;
    }
    let (radix, non_decimal, digits) =
        if input.len() >= 2 && (input.starts_with("0x") || input.starts_with("0X")) {
            (16, true, &input[2..])
        } else if input.len() >= 2 && input.starts_with('0') {
            (8, true, &input[1..])
        } else {
            (10, false, input)
        };
    if digits.is_empty() {
        return Some((0, true));
    }
    let mut value: u64 = 0;
    for c in digits.chars() {
        let digit = c.to_digit(radix)?;
        value = value
            .saturating_mul(u64::from(radix))
            .saturating_add(u64::from(digit));
    }
    Some((value, non_decimal))
}

/// The IPv4 parser (§3.5).
fn parse_ipv4(input: &str) -> Option<Ipv4Addr> {
    let mut parts: Vec<&str> = input.split('.').collect();
    if parts.last() == Some(&"") && parts.len() > 1 {
        parts.pop();
    }
    if parts.len() > 4 {
        return None;
    }
    let mut numbers: Vec<u64> = Vec::with_capacity(parts.len());
    for part in &parts {
        let (number, _) = parse_ipv4_number(part)?;
        numbers.push(number);
    }
    let (last, rest) = numbers.split_last()?;
    if rest.iter().any(|n| *n > 255) {
        return None;
    }
    let last_limit = 256u64.pow((5 - numbers.len()) as u32);
    if *last >= last_limit {
        return None;
    }
    let mut ipv4 = *last;
    for (counter, &n) in rest.iter().enumerate() {
        ipv4 += n * 256u64.pow((3 - counter) as u32);
    }
    Some(Ipv4Addr::from(ipv4 as u32))
}

/// One IPv6 piece: one or more hex digits whose value fits in 16
/// bits (leading zeros are tolerated by the parser; the
/// serializer never emits them).
fn parse_ipv6_piece(text: &str) -> Option<u16> {
    if text.is_empty() {
        return None;
    }
    let mut value: u32 = 0;
    for c in text.chars() {
        let digit = c.to_digit(16)?;
        value = value.checked_mul(16)?.checked_add(digit)?;
        if value > 0xFFFF {
            return None;
        }
    }
    Some(value as u16)
}

/// The IPv4 tail inside an IPv6 address: exactly four decimal
/// parts, each 0–255 without leading zeros.
fn parse_ipv6_ipv4_tail(text: &str) -> Option<[u16; 2]> {
    let parts: Vec<&str> = text.split('.').collect();
    if parts.len() != 4 {
        return None;
    }
    let mut octets = [0u32; 4];
    for (i, part) in parts.iter().enumerate() {
        if part.is_empty()
            || !part.bytes().all(|b| b.is_ascii_digit())
            || (part.len() > 1 && part.starts_with('0'))
        {
            return None;
        }
        let value: u32 = part.parse().ok()?;
        if value > 255 {
            return None;
        }
        octets[i] = value;
    }
    let combined = (octets[0] << 24) | (octets[1] << 16) | (octets[2] << 8) | octets[3];
    Some([(combined >> 16) as u16, (combined & 0xFFFF) as u16])
}

/// Parse a colon-separated run of IPv6 pieces; when
/// `allow_ipv4_tail` is set, a final piece containing `.` is
/// read as the IPv4 tail (two pieces).
fn parse_ipv6_pieces(text: &str, allow_ipv4_tail: bool) -> Option<Vec<u16>> {
    if text.is_empty() {
        return Some(Vec::new());
    }
    let raw: Vec<&str> = text.split(':').collect();
    let mut pieces = Vec::with_capacity(raw.len());
    for (i, piece) in raw.iter().enumerate() {
        let is_last = i + 1 == raw.len();
        if allow_ipv4_tail && is_last && piece.contains('.') {
            pieces.extend_from_slice(&parse_ipv6_ipv4_tail(piece)?);
        } else {
            pieces.push(parse_ipv6_piece(piece)?);
        }
    }
    Some(pieces)
}

/// The IPv6 parser (§3.5): `::` compression at most once, eight
/// pieces total (an IPv4 tail counts as two), compression must
/// stand for at least one piece.
fn parse_ipv6(input: &str) -> Option<Ipv6Addr> {
    if input.is_empty() {
        return None;
    }
    let halves: Vec<&str> = input.split("::").collect();
    let pieces: Vec<u16> = match halves.len() {
        1 => {
            let parsed = parse_ipv6_pieces(input, true)?;
            if parsed.len() != 8 {
                return None;
            }
            parsed
        }
        2 => {
            let left = parse_ipv6_pieces(halves[0], false)?;
            let right = parse_ipv6_pieces(halves[1], true)?;
            let explicit = left.len() + right.len();
            if explicit >= 8 {
                return None;
            }
            let mut assembled = left;
            assembled.resize(assembled.len() + (8 - explicit), 0);
            assembled.extend_from_slice(&right);
            assembled
        }
        _ => return None,
    };
    let mut octets = [0u8; 16];
    for (i, piece) in pieces.iter().enumerate() {
        octets[i * 2] = (piece >> 8) as u8;
        octets[i * 2 + 1] = (piece & 0xFF) as u8;
    }
    Some(Ipv6Addr::from(octets))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    fn parse(input: &str) -> Url {
        Url::parse(input).expect("should parse")
    }

    fn href(input: &str) -> String {
        parse(input).to_string()
    }

    // -- basics ----------------------------------------------------

    #[test]
    fn parses_simple_http_url() {
        let url = parse("http://example.com/foo?x=1#frag");
        assert_eq!(url.scheme(), "http");
        assert_eq!(url.host_str(), Some("example.com".to_string()));
        assert_eq!(url.port(), None);
        assert_eq!(url.path(), "/foo");
        assert_eq!(url.query(), Some("x=1"));
        assert_eq!(url.fragment(), Some("frag"));
    }

    #[test]
    fn scheme_and_host_are_lowercased() {
        let url = parse("HTTP://EXAMPLE.COM/Path");
        assert_eq!(url.scheme(), "http");
        assert_eq!(url.host_str(), Some("example.com".to_string()));
        assert_eq!(url.path(), "/Path");
    }

    #[test]
    fn default_port_is_elided_but_kept_accessible() {
        let url = parse("https://example.com:443/");
        assert_eq!(url.port(), None);
        assert_eq!(url.port_or_known_default(), Some(443));
        assert_eq!(url.to_string(), "https://example.com/");
        let url = parse("https://example.com:8443/");
        assert_eq!(url.port(), Some(8443));
        assert_eq!(url.to_string(), "https://example.com:8443/");
    }

    #[test]
    fn empty_path_on_authority_url_serialises_as_slash() {
        assert_eq!(href("http://example.com"), "http://example.com/");
        assert_eq!(href("http://example.com?q=1"), "http://example.com/?q=1");
    }

    #[test]
    fn leading_and_trailing_controls_are_stripped() {
        assert_eq!(href("  https://example.com/\t"), "https://example.com/");
        assert_eq!(href("\u{01}https://example.com"), "https://example.com/");
    }

    #[test]
    fn tabs_and_newlines_are_removed_everywhere() {
        assert_eq!(href("https://exa\tmple.com/a\nb"), "https://example.com/ab");
    }

    #[test]
    fn userinfo_is_parsed_and_encoded() {
        let url = parse("https://user:p%40ss@example.com/");
        assert_eq!(url.username(), "user");
        assert_eq!(url.password(), "p%40ss");
        assert_eq!(url.to_string(), "https://user:p%40ss@example.com/");
        let url = parse("https://user@example.com/");
        assert_eq!(url.username(), "user");
        assert_eq!(url.password(), "");
        assert_eq!(url.to_string(), "https://user@example.com/");
    }

    #[test]
    fn port_validation() {
        assert_eq!(
            url_err("https://example.com:70000/"),
            UrlParseError::PortOutOfRange {
                input: "https://example.com:70000/".to_string()
            }
        );
        assert!(matches!(
            url_err("https://example.com:7z/"),
            UrlParseError::InvalidPort { .. }
        ));
        assert_eq!(parse("https://example.com:/").port(), None);
        assert_eq!(href("https://example.com:/x"), "https://example.com/x");
    }

    fn url_err(input: &str) -> UrlParseError {
        Url::parse(input).expect_err("should fail")
    }

    #[test]
    fn missing_scheme_without_base_fails() {
        assert!(matches!(
            url_err("example.com/x"),
            UrlParseError::MissingScheme { .. }
        ));
        assert!(matches!(
            url_err("/abs/path"),
            UrlParseError::MissingScheme { .. }
        ));
        assert!(matches!(url_err(""), UrlParseError::MissingScheme { .. }));
    }

    #[test]
    fn invalid_scheme_fails() {
        assert!(matches!(
            url_err("1http://example.com/"),
            UrlParseError::MissingScheme { .. }
        ));
        assert!(Url::parse("ht tp://example.com/").is_err());
    }

    #[test]
    fn special_scheme_missing_host_fails() {
        assert!(matches!(
            url_err("https://"),
            UrlParseError::MissingHost { .. }
        ));
        assert!(matches!(
            url_err("https://:443/"),
            UrlParseError::MissingHost { .. }
        ));
        // Extra slashes are skipped by the spec's
        // special-authority-ignore-slashes state.
        assert_eq!(href("https:///foo"), "https://foo/");
    }

    #[test]
    fn special_scheme_missing_slashes_still_parses_host() {
        assert_eq!(href("https:example.org"), "https://example.org/");
        assert_eq!(href("https:\\\\example.org\\x"), "https://example.org/x");
    }

    #[test]
    fn special_scheme_backslash_is_a_path_delimiter() {
        assert_eq!(href("https://example.org\\a\\b"), "https://example.org/a/b");
    }

    // -- paths -----------------------------------------------------

    #[test]
    fn dot_segments_resolve() {
        assert_eq!(
            href("https://example.org/a/b/../c"),
            "https://example.org/a/c"
        );
        assert_eq!(href("https://example.org/a/./b"), "https://example.org/a/b");
        assert_eq!(href("https://example.org/a/b/.."), "https://example.org/a/");
        assert_eq!(
            href("https://example.org/a/b/."),
            "https://example.org/a/b/"
        );
        assert_eq!(href("https://example.org/../x"), "https://example.org/x");
        assert_eq!(
            href("https://example.org/a/%2e%2e/b"),
            "https://example.org/b"
        );
        assert_eq!(
            href("https://example.org/a/.%2E/b"),
            "https://example.org/b"
        );
    }

    #[test]
    fn path_segments_accessor() {
        let url = parse("https://example.org/a//b");
        assert_eq!(
            url.path_segments(),
            Some(vec!["a".to_string(), "".to_string(), "b".to_string()].as_slice())
        );
    }

    #[test]
    fn path_percent_encoding() {
        assert_eq!(
            href("https://example.org/a b/ü?x=1 2#fr ag"),
            "https://example.org/a%20b/%C3%BC?x=1%202#fr%20ag"
        );
        // Existing escapes survive untouched.
        assert_eq!(
            href("https://example.org/%41%2f"),
            "https://example.org/%41%2f"
        );
    }

    #[test]
    fn query_encoding_sets_differ_for_special_schemes() {
        assert_eq!(href("https://e.org/?a='b"), "https://e.org/?a=%27b");
        assert_eq!(href("foo://h/?a='b"), "foo://h/?a='b");
        assert_eq!(href("foo://h/?a=<b>"), "foo://h/?a=%3Cb%3E");
    }

    // -- hosts -----------------------------------------------------

    #[test]
    fn idna_host_is_punycode_encoded() {
        let url = parse("https://bücher.de/");
        assert_eq!(url.host_str(), Some("xn--bcher-kva.de".to_string()));
        assert_eq!(url.to_string(), "https://xn--bcher-kva.de/");
        assert_eq!(href("https://☃.com/"), "https://xn--n3h.com/");
        assert_eq!(href("https://☕.example/"), "https://xn--53h.example/");
        assert_eq!(href("https://faß.example/"), "https://xn--fa-hia.example/");
    }

    #[test]
    fn idna_cold_ascii_punycode_label_passes_through() {
        // beStrict=false: ASCII input is lowercased even when
        // UTS #46 would reject the label's validity.
        assert_eq!(
            href("https://XN--8I7CAA.example/"),
            "https://xn--8i7caa.example/"
        );
    }

    #[test]
    fn host_percent_decoding_happens_before_domain_parsing() {
        assert_eq!(href("https://exam%70le.org/"), "https://example.org/");
        assert!(matches!(
            url_err("https://exa%23mple.org/"),
            UrlParseError::InvalidDomain { .. }
        ));
    }

    #[test]
    fn domain_with_forbidden_code_point_fails() {
        assert!(Url::parse("https://exa mple.org/").is_err());
        assert!(matches!(
            url_err("https://example^org/"),
            UrlParseError::InvalidDomain { .. }
        ));
    }

    #[test]
    fn ipv4_parsing_covers_spec_radices_and_shapes() {
        assert_eq!(href("https://127.0.0.1/"), "https://127.0.0.1/");
        assert_eq!(href("https://127.1/"), "https://127.0.0.1/");
        assert_eq!(href("https://0/"), "https://0.0.0.0/");
        assert_eq!(href("https://0x7f.1/"), "https://127.0.0.1/");
        assert_eq!(href("https://0177.0.0.1/"), "https://127.0.0.1/");
        assert_eq!(href("https://1.2.3.4./"), "https://1.2.3.4/");
        assert!(Url::parse("https://1.2.3.4.5/").is_err());
        assert!(Url::parse("https://256.0.0.1/").is_err());
        assert!(Url::parse("https://09/").is_err());
        assert!(Url::parse("https://4294967296/").is_err());
    }

    #[test]
    fn number_ending_domain_is_treated_as_failed_ipv4() {
        // Ends-in-a-number domains go through the IPv4 parser;
        // a non-numeric earlier part is a failure, not a domain.
        assert!(Url::parse("https://example.255/").is_err());
        assert!(Url::parse("https://test.42/").is_err());
        // The same text under a non-special scheme stays an
        // opaque host.
        assert_eq!(href("foo://test.42/"), "foo://test.42/");
    }

    #[test]
    fn ipv6_parsing_and_serialisation() {
        assert_eq!(href("https://[::1]/"), "https://[::1]/");
        assert_eq!(href("https://[0:0::1]/x"), "https://[::1]/x");
        assert_eq!(
            href("https://[1:2:3:4:5:6:7:8]/"),
            "https://[1:2:3:4:5:6:7:8]/"
        );
        assert_eq!(
            href("https://[::ffff:127.0.0.1]/"),
            "https://[::ffff:7f00:1]/"
        );
        assert_eq!(href("http://[::1]:8080/"), "http://[::1]:8080/");
        // The compressed run is the first *longest* zero run,
        // not the first run longer than one piece (§3.6).
        assert_eq!(href("https://[1:0:0:2:0:0:0:3]/"), "https://[1:0:0:2::3]/");
        assert_eq!(href("https://[0:0:1:0:0:0:1:0]/"), "https://[0:0:1::1:0]/");
        // Equal-length runs: the first wins; a single zero
        // piece is never compressed.
        assert_eq!(
            href("https://[1:0:0:1:1:0:0:1]/"),
            "https://[1::1:1:0:0:1]/"
        );
        assert_eq!(
            href("https://[1:0:1:1:1:1:1:1]/"),
            "https://[1:0:1:1:1:1:1:1]/"
        );
        assert!(Url::parse("https://[::1/").is_err());
        assert!(Url::parse("https://[1::1::1]/").is_err());
        assert!(Url::parse("https://[1:2:3]/").is_err());
        assert!(Url::parse("https://[:1]/").is_err());
        assert!(Url::parse("https://[::ffff:127.0.0.4000]/").is_err());
        assert!(Url::parse("https://[::ffff:127.00.0.1]/").is_err());
    }

    #[test]
    fn host_enum_forms() {
        assert_eq!(
            parse("https://127.0.0.1/").host(),
            Some(&Host::Ipv4(Ipv4Addr::new(127, 0, 0, 1)))
        );
        assert_eq!(
            parse("foo://EXAMPLE.com/").host_str(),
            Some("EXAMPLE.com".to_string())
        );
        assert_eq!(
            parse("foo://ex%20ample/").host_str(),
            Some("ex%20ample".to_string())
        );
        assert!(Url::parse("foo://exa[mple.org/").is_err());
    }

    #[test]
    fn opaque_host_preserves_case_and_encodes_non_ascii() {
        assert_eq!(href("foo://faß.example/"), "foo://fa%C3%9F.example/");
        assert_eq!(href("foo://h/"), "foo://h/");
    }

    // -- opaque paths and non-authority schemes --------------------

    #[test]
    fn cannot_be_a_base_urls() {
        let url = parse("mailto:user@example.org");
        assert!(url.cannot_be_a_base());
        assert_eq!(url.host(), None);
        assert_eq!(url.path(), "user@example.org");
        assert_eq!(url.path_segments(), None);
        assert_eq!(url.to_string(), "mailto:user@example.org");
        // A space inside an opaque path stays literal (§4.4
        // opaque path state): only a space immediately before
        // `?` or `#` becomes `%20`.
        assert_eq!(href("data:,a b?x=1"), "data:,a b?x=1");
    }

    #[test]
    fn opaque_path_encoding_uses_c0_set() {
        // Space, `"`, `<`, `>`, and backtick are not in the C0
        // control set and stay literal in an opaque path.
        assert_eq!(href("data:,a b"), "data:,a b");
        assert_eq!(href("data:,a\"b"), "data:,a\"b");
        assert_eq!(href("data:,a<b>"), "data:,a<b>");
        assert_eq!(href("data:,a`b"), "data:,a`b");
        assert_eq!(href("mailto:a b@x"), "mailto:a b@x");
        // A space immediately before `?` or `#` becomes `%20`.
        assert_eq!(href("data:,a ?x=1"), "data:,a%20?x=1");
        assert_eq!(href("data:,a #f"), "data:,a%20#f");
        // C0 controls and non-ASCII are encoded.
        assert_eq!(href("data:,é"), "data:,%C3%A9");
        assert_eq!(href("data:,\u{1}x"), "data:,%01x");
    }

    #[test]
    fn path_absolute_without_authority() {
        assert_eq!(href("foo:/x/y"), "foo:/x/y");
        assert_eq!(href("foo:/.//x"), "foo:/.//x");
    }

    #[test]
    fn non_special_authority_empty_host_is_allowed() {
        assert_eq!(href("foo:///x"), "foo:///x");
        let url = parse("foo:///x");
        assert_eq!(url.host(), Some(&Host::Empty));
        assert!(url.host().expect("host").is_empty());
    }

    // -- file: -----------------------------------------------------

    #[test]
    fn file_urls() {
        assert_eq!(href("file:///etc/passwd"), "file:///etc/passwd");
        assert_eq!(href("file://host/share/x"), "file://host/share/x");
        assert_eq!(href("file:/etc/passwd"), "file:///etc/passwd");
        assert_eq!(href("file:c:/x/y"), "file:///c:/x/y");
        assert_eq!(href("file:///c|/x"), "file:///c:/x");
        assert_eq!(href("file://c:/x"), "file:///c:/x");
        assert_eq!(href("file:path"), "file:///path");
        let url = parse("file:///etc/passwd");
        assert_eq!(url.host(), Some(&Host::Empty));
        assert_eq!(url.port_or_known_default(), None);
    }

    #[test]
    fn file_relative_against_file_base() {
        let base = parse("file:///d:/a/b.txt");
        assert_eq!(
            Url::parse_with_base("c.txt", &base)
                .expect("parse")
                .to_string(),
            "file:///d:/a/c.txt"
        );
    }

    #[test]
    fn file_state_against_file_base() {
        let base = parse("file:///a/b");
        let resolve = |input: &str| {
            Url::parse_with_base(input, &base)
                .expect("resolve")
                .to_string()
        };
        // `?`/`#`/empty keep the base path (file state, §4.4).
        assert_eq!(resolve("file:?q"), "file:///a/b?q");
        assert_eq!(resolve("file:#f"), "file:///a/b#f");
        assert_eq!(resolve("file:"), "file:///a/b");
        assert_eq!(resolve("file:foo"), "file:///a/foo");
        assert_eq!(resolve("file:/foo"), "file:///foo");
        assert_eq!(resolve("file://other/foo"), "file://other/foo");
        assert_eq!(resolve("file:c:/x"), "file:///c:/x");
        // The base query survives `#`-only and empty references.
        let queried = parse("file:///a/b?old#oldf");
        assert_eq!(
            Url::parse_with_base("file:#f", &queried)
                .expect("resolve")
                .to_string(),
            "file:///a/b?old#f"
        );
        assert_eq!(
            Url::parse_with_base("file:", &queried)
                .expect("resolve")
                .to_string(),
            "file:///a/b?old"
        );
    }

    #[test]
    fn file_state_keeps_base_host_and_drive_letter() {
        let hosted = parse("file://host/a/b");
        assert_eq!(
            Url::parse_with_base("file:foo", &hosted)
                .expect("resolve")
                .to_string(),
            "file://host/a/foo"
        );
        assert_eq!(
            Url::parse_with_base("file:/foo", &hosted)
                .expect("resolve")
                .to_string(),
            "file://host/foo"
        );
        assert_eq!(
            Url::parse_with_base("file:c:/x", &hosted)
                .expect("resolve")
                .to_string(),
            "file://host/c:/x"
        );
        // A leading drive letter on the base path is prepended
        // to a single-slash file path that has none of its own.
        let driven = parse("file:///c:/a/b");
        assert_eq!(
            Url::parse_with_base("file:/foo", &driven)
                .expect("resolve")
                .to_string(),
            "file:///c:/foo"
        );
        assert_eq!(
            Url::parse_with_base("/foo", &driven)
                .expect("resolve")
                .to_string(),
            "file:///c:/foo"
        );
        assert_eq!(
            Url::parse_with_base("file:/c:/x", &driven)
                .expect("resolve")
                .to_string(),
            "file:///c:/x"
        );
    }

    #[test]
    fn file_localhost_host_is_empty() {
        assert_eq!(href("file://localhost/x"), "file:///x");
        assert_eq!(href("file://LOCALHOST/x"), "file:///x");
        assert_eq!(href("file://localhost./x"), "file://localhost./x");
        let base = parse("file:///a/b");
        assert_eq!(
            Url::parse_with_base("//localhost/foo", &base)
                .expect("resolve")
                .to_string(),
            "file:///foo"
        );
        assert_eq!(
            Url::parse_with_base("//other/foo", &base)
                .expect("resolve")
                .to_string(),
            "file://other/foo"
        );
    }

    // -- relative resolution ----------------------------------------

    #[test]
    fn relative_references_resolve_against_base() {
        let base = parse("https://example.org/a/b/c?q=1#frag");
        let resolve = |input: &str| {
            Url::parse_with_base(input, &base)
                .expect("resolve")
                .to_string()
        };
        assert_eq!(resolve("d"), "https://example.org/a/b/d");
        assert_eq!(resolve("../e"), "https://example.org/a/e");
        assert_eq!(resolve("./f"), "https://example.org/a/b/f");
        assert_eq!(resolve("/abs"), "https://example.org/abs");
        assert_eq!(resolve("//other.org/x"), "https://other.org/x");
        assert_eq!(resolve("?q=2"), "https://example.org/a/b/c?q=2");
        assert_eq!(resolve("#new"), "https://example.org/a/b/c?q=1#new");
        assert_eq!(resolve(""), "https://example.org/a/b/c?q=1");
        assert_eq!(resolve(".."), "https://example.org/a/");
        assert_eq!(resolve("."), "https://example.org/a/b/");
        assert_eq!(resolve("/../x"), "https://example.org/x");
    }

    #[test]
    fn same_scheme_special_resolves_against_base() {
        // Scheme state rule 6 (§4.4): a special scheme equal to
        // the base scheme goes through the special-relative-or-
        // authority state instead of naming a new host.
        let base = parse("https://example.org/a/b");
        let resolve = |input: &str| {
            Url::parse_with_base(input, &base)
                .expect("resolve")
                .to_string()
        };
        assert_eq!(resolve("https:foo"), "https://example.org/a/foo");
        assert_eq!(resolve("https:/foo"), "https://example.org/foo");
        assert_eq!(resolve("https://other.org/x"), "https://other.org/x");
        assert_eq!(resolve("https:./foo"), "https://example.org/a/foo");
        assert_eq!(resolve("https:../foo"), "https://example.org/foo");
        assert_eq!(resolve("https:?q=1"), "https://example.org/a/b?q=1");
        assert_eq!(resolve("https:#f"), "https://example.org/a/b#f");
        assert_eq!(resolve("https:"), "https://example.org/a/b");
        assert_eq!(resolve("https:/"), "https://example.org/");
        assert_eq!(resolve("https:\\foo"), "https://example.org/foo");
        assert_eq!(resolve("https:\\\\foo"), "https://foo/");
        assert_eq!(resolve("https:/\\foo"), "https://foo/");
        assert!(Url::parse_with_base("https://", &base).is_err());
        // Authority (credentials, port) is kept for relative
        // same-scheme references against a credentialed base.
        let credentialed = parse("https://user:pass@example.org:8443/a/b?old#oldf");
        assert_eq!(
            Url::parse_with_base("https:foo", &credentialed)
                .expect("resolve")
                .to_string(),
            "https://user:pass@example.org:8443/a/foo"
        );
        // A different special scheme still names a new host.
        assert_eq!(resolve("http:foo"), "http://foo/");
        // Without a base the ignore-slashes behaviour is kept.
        assert_eq!(href("https:foo"), "https://foo/");
        assert_eq!(href("https:/foo"), "https://foo/");
    }

    #[test]
    fn relative_against_opaque_base_only_allows_fragment() {
        let base = parse("mailto:user@example.org");
        assert_eq!(
            Url::parse_with_base("#frag", &base)
                .expect("fragment")
                .to_string(),
            "mailto:user@example.org#frag"
        );
        assert!(Url::parse_with_base("other@example.org", &base).is_err());
        assert!(Url::parse_with_base("", &base).is_err());
    }

    #[test]
    fn scheme_relative_against_non_special_base() {
        let base = parse("foo://a/b");
        assert_eq!(
            Url::parse_with_base("//c/d", &base)
                .expect("resolve")
                .to_string(),
            "foo://c/d"
        );
    }

    #[test]
    fn special_scheme_defaults_for_ws_wss_ftp() {
        assert_eq!(parse("ws://h:80/").port(), None);
        assert_eq!(parse("wss://h:443/").port_or_known_default(), Some(443));
        assert_eq!(parse("ftp://h:21/").port(), None);
        assert_eq!(href("ftp://h/x"), "ftp://h/x");
    }

    // -- origin, search params, misc --------------------------------

    #[test]
    fn serialised_origin_cases() {
        assert_eq!(
            parse("https://example.com:443/x").serialised_origin(),
            "https://example.com"
        );
        assert_eq!(
            parse("https://example.com:8443/x").serialised_origin(),
            "https://example.com:8443"
        );
        assert_eq!(parse("file:///etc/passwd").serialised_origin(), "null");
        assert_eq!(parse("mailto:user@example.org").serialised_origin(), "null");
        // Tuple origins only for ftp/http/https/ws/wss (§4.7):
        // a non-special scheme with a host is opaque.
        assert_eq!(parse("foo://h/x").serialised_origin(), "null");
        assert_eq!(parse("file://host/x").serialised_origin(), "null");
        assert_eq!(parse("ftp://h/x").serialised_origin(), "ftp://h");
        assert_eq!(parse("ws://h/x").serialised_origin(), "ws://h");
        assert_eq!(parse("wss://h/x").serialised_origin(), "wss://h");
    }

    #[test]
    fn search_params_come_from_query() {
        let url = parse("https://example.org/?a=1&a=2&b=x+y");
        let params = url.search_params();
        assert_eq!(params.get_all("a"), vec!["1", "2"]);
        assert_eq!(params.get("b"), Some("x y"));
        let bare = parse("https://example.org/");
        assert!(bare.search_params().is_empty());
    }

    #[test]
    fn from_str_and_display_round_trip() {
        let url: Url = "https://example.org/a?b=1#c".parse().expect("fromstr");
        assert_eq!(format!("{url}"), "https://example.org/a?b=1#c");
        assert_eq!(url.as_str(), url.to_string());
        assert_eq!(
            Url::parse("https://example.org/a?b=1#c").expect("parse"),
            url
        );
    }

    #[test]
    fn equality_uses_normalised_components() {
        assert_eq!(
            parse("https://EXAMPLE.org:443/a"),
            parse("https://example.org/a")
        );
        assert_ne!(
            parse("https://example.org/a"),
            parse("https://example.org/b")
        );
    }

    #[test]
    fn parse_serialise_is_idempotent() {
        for input in [
            "https://user:pass@example.org:8443/a/../b?x=1 2#fr ag",
            "https://[::ffff:127.0.0.1]/x",
            "foo://h/a%20b",
            "mailto:user@example.org?subject=a b",
            "file:///c:/x",
        ] {
            let once = href(input);
            assert_eq!(href(&once), once, "not idempotent for {input}");
        }
    }
}
