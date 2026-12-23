//! What a navigation response is (M3-59): a page, plain text, or a
//! file Spiral cannot show. Decided from the response headers and
//! the first bytes of the body, before anything parses it.
//!
//! Follows the WHATWG MIME Sniffing standard where the answer
//! matters here: a declared type is believed, so `text/plain` never
//! becomes a page however much it looks like one. Only a missing or
//! meaningless type is sniffed, and `X-Content-Type-Options:
//! nosniff` keeps even that from finding HTML.

use std::collections::HashMap;

/// Most body bytes the sniffing rules look at (the standard's
/// resource header length).
pub const SNIFF_LEN: usize = 1445;

/// How a response body is to be treated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DocumentType {
    /// Parse as HTML.
    Html {
        /// `charset` from `Content-Type`.
        charset: Option<String>,
    },
    /// Show as text. Nothing in it runs.
    Text {
        /// `charset` from `Content-Type`.
        charset: Option<String>,
    },
    /// Spiral cannot show it.
    Other {
        /// MIME type, such as `application/pdf`.
        essence: String,
    },
}

/// What `Content-Disposition` asks for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Disposition {
    /// Save the response instead of showing it.
    pub attachment: bool,
    /// The server's file name, exactly as sent. Untrusted: it may
    /// hold path separators or control characters.
    pub filename: Option<String>,
}

struct Mime {
    essence: String,
    charset: Option<String>,
}

/// Split at `separator` outside quoted strings.
fn split_unquoted(input: &str, separator: char) -> Vec<&str> {
    let (mut parts, mut start) = (Vec::new(), 0);
    let (mut quoted, mut escaped) = (false, false);
    for (at, ch) in input.char_indices() {
        if escaped {
            escaped = false;
        } else if quoted && ch == '\\' {
            escaped = true;
        } else if ch == '"' {
            quoted = !quoted;
        } else if ch == separator && !quoted {
            parts.push(&input[start..at]);
            start = at + ch.len_utf8();
        }
    }
    parts.push(&input[start..]);
    parts
}

/// The value of parameter `name` among `parts` (first wins).
fn parameter(parts: &[&str], name: &str) -> Option<String> {
    parts.iter().find_map(|part| {
        let (key, value) = part.split_once('=')?;
        if !key.trim().eq_ignore_ascii_case(name) {
            return None;
        }
        let value = value.trim();
        let Some(quoted) = value.strip_prefix('"') else {
            return Some(value.to_string());
        };
        let mut out = String::new();
        let mut chars = quoted.chars();
        while let Some(ch) = chars.next() {
            match ch {
                '"' => break,
                '\\' => out.extend(chars.next()),
                _ => out.push(ch),
            }
        }
        Some(out)
    })
}

fn is_token(text: &str) -> bool {
    !text.is_empty()
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
}

fn parse_mime(input: &str) -> Option<Mime> {
    let parts = split_unquoted(input, ';');
    let essence = parts[0].trim().to_ascii_lowercase();
    let (kind, subtype) = essence.split_once('/')?;
    if !is_token(kind) || !is_token(subtype) {
        return None;
    }
    Some(Mime {
        charset: parameter(&parts[1..], "charset").filter(|label| !label.is_empty()),
        essence,
    })
}

/// The last usable type in a `Content-Type` value (repeated headers
/// arrive joined by commas), as the Fetch standard extracts it.
fn extract_mime(value: &str) -> Option<Mime> {
    split_unquoted(value, ',')
        .into_iter()
        .filter_map(parse_mime)
        .rfind(|mime| mime.essence != "*/*")
}

/// Types shown as text: anything textual except HTML itself.
fn is_text(essence: &str) -> bool {
    essence.starts_with("text/")
        || matches!(
            essence,
            "application/json"
                | "application/xml"
                | "application/javascript"
                | "application/x-javascript"
                | "application/ecmascript"
        )
        || (essence.starts_with("application/")
            && (essence.ends_with("+json") || essence.ends_with("+xml")))
}

fn has_bom(prefix: &[u8]) -> bool {
    prefix.starts_with(&[0xFE, 0xFF])
        || prefix.starts_with(&[0xFF, 0xFE])
        || prefix.starts_with(&[0xEF, 0xBB, 0xBF])
}

/// Whether the bytes are something no text file holds.
fn is_binary(prefix: &[u8]) -> bool {
    !has_bom(prefix)
        && prefix
            .iter()
            .any(|b| matches!(b, 0x00..=0x08 | 0x0B | 0x0E..=0x1A | 0x1C..=0x1F))
}

/// Whether the body opens with one of the standard's HTML signs.
fn looks_like_html(prefix: &[u8]) -> bool {
    const TAGS: [&[u8]; 16] = [
        b"<!DOCTYPE HTML",
        b"<HTML",
        b"<HEAD",
        b"<SCRIPT",
        b"<IFRAME",
        b"<H1",
        b"<DIV",
        b"<FONT",
        b"<TABLE",
        b"<A",
        b"<STYLE",
        b"<TITLE",
        b"<B",
        b"<BODY",
        b"<BR",
        b"<P",
    ];
    let start = prefix
        .iter()
        .position(|b| !matches!(b, b'\t' | b'\n' | 0x0C | b'\r' | b' '))
        .unwrap_or(prefix.len());
    let body = &prefix[start..];
    body.starts_with(b"<!--")
        || TAGS.iter().any(|tag| {
            body.len() > tag.len()
                && body[..tag.len()].eq_ignore_ascii_case(tag)
                && matches!(body[tag.len()], b' ' | b'>')
        })
}

fn other(essence: &str) -> DocumentType {
    DocumentType::Other {
        essence: essence.to_string(),
    }
}

/// Decide what a response with `headers` (lowercased names) is.
/// `prefix` is the start of its body: at least [`SNIFF_LEN`] bytes,
/// or all of it when shorter.
#[must_use]
pub fn document_type(headers: &HashMap<String, String>, prefix: &[u8]) -> DocumentType {
    let prefix = &prefix[..prefix.len().min(SNIFF_LEN)];
    let nosniff = headers
        .get("x-content-type-options")
        .and_then(|value| value.split(',').next())
        .is_some_and(|value| value.trim().eq_ignore_ascii_case("nosniff"));
    let declared = headers.get("content-type").map(String::as_str);
    let mime = declared.and_then(extract_mime).filter(|mime| {
        !matches!(
            mime.essence.as_str(),
            "unknown/unknown" | "application/unknown"
        )
    });
    let Some(Mime { essence, charset }) = mime else {
        return if !nosniff && looks_like_html(prefix) {
            DocumentType::Html { charset: None }
        } else if prefix.starts_with(b"%PDF-") {
            other("application/pdf")
        } else if is_binary(prefix) {
            other("application/octet-stream")
        } else {
            DocumentType::Text { charset: None }
        };
    };
    if matches!(essence.as_str(), "text/html" | "application/xhtml+xml") {
        return DocumentType::Html { charset };
    }
    // Old servers label unknown files with exactly these values, so
    // the standard checks them for binary data (and nothing else).
    let default_label = matches!(
        declared,
        Some(
            "text/plain"
                | "text/plain; charset=ISO-8859-1"
                | "text/plain; charset=iso-8859-1"
                | "text/plain; charset=UTF-8"
        )
    );
    if default_label && !nosniff && is_binary(prefix) {
        return other("application/octet-stream");
    }
    if is_text(&essence) {
        DocumentType::Text { charset }
    } else {
        DocumentType::Other { essence }
    }
}

/// Decode an RFC 8187 `filename*` value (`UTF-8''na%C3%AFve.txt`).
fn decode_extended(value: &str) -> Option<String> {
    let mut parts = value.splitn(3, '\'');
    let (charset, _language, text) = (parts.next()?, parts.next()?, parts.next()?);
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.bytes();
    while let Some(byte) = rest.next() {
        if byte == b'%' {
            let hex = [rest.next()?, rest.next()?];
            let hex = std::str::from_utf8(&hex).ok()?;
            bytes.push(u8::from_str_radix(hex, 16).ok()?);
        } else {
            bytes.push(byte);
        }
    }
    if charset.eq_ignore_ascii_case("utf-8") {
        String::from_utf8(bytes).ok()
    } else if charset.eq_ignore_ascii_case("iso-8859-1") {
        Some(bytes.into_iter().map(char::from).collect())
    } else {
        None
    }
}

/// Read `Content-Disposition` (RFC 6266). Any type but `inline`
/// means save; a value with no type at all does not.
#[must_use]
pub fn disposition(headers: &HashMap<String, String>) -> Disposition {
    let Some(value) = headers.get("content-disposition") else {
        return Disposition::default();
    };
    let parts = split_unquoted(value, ';');
    let kind = parts[0].trim();
    Disposition {
        attachment: !kind.is_empty() && !kind.contains('=') && !kind.eq_ignore_ascii_case("inline"),
        filename: parameter(&parts, "filename*")
            .and_then(|value| decode_extended(&value))
            .or_else(|| parameter(&parts, "filename"))
            .filter(|name| !name.is_empty()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect()
    }

    fn typed(content_type: &str, body: &[u8]) -> DocumentType {
        document_type(&headers(&[("content-type", content_type)]), body)
    }

    fn html(charset: Option<&str>) -> DocumentType {
        DocumentType::Html {
            charset: charset.map(str::to_string),
        }
    }

    fn text(charset: Option<&str>) -> DocumentType {
        DocumentType::Text {
            charset: charset.map(str::to_string),
        }
    }

    const PAGE: &[u8] = b"<!doctype html><script>1</script>";

    #[test]
    fn a_declared_type_is_believed() {
        assert_eq!(typed("text/html", b"plain words"), html(None));
        assert_eq!(
            typed("Text/HTML ; Charset=\"Shift_JIS\"", PAGE),
            html(Some("Shift_JIS"))
        );
        for never_html in [
            "text/plain",
            "text/css",
            "application/json",
            "application/ld+json",
            "text/xml",
            "application/rss+xml",
        ] {
            assert_eq!(typed(never_html, PAGE), text(None), "{never_html}");
        }
        assert_eq!(typed("application/pdf", PAGE), other("application/pdf"));
        assert_eq!(typed("image/svg+xml", PAGE), other("image/svg+xml"));
    }

    #[test]
    fn a_missing_or_meaningless_type_is_sniffed() {
        for headers in [
            headers(&[]),
            headers(&[("content-type", "")]),
            headers(&[("content-type", "html")]),
            headers(&[("content-type", "*/*")]),
            headers(&[("content-type", "unknown/unknown")]),
        ] {
            assert_eq!(document_type(&headers, PAGE), html(None), "{headers:?}");
            assert_eq!(document_type(&headers, b"  \n<P>hi"), html(None));
            assert_eq!(document_type(&headers, b"<!-- x"), html(None));
            assert_eq!(document_type(&headers, b"<pre>hi"), text(None));
            assert_eq!(document_type(&headers, b"<p"), text(None));
            assert_eq!(document_type(&headers, b""), text(None));
            assert_eq!(
                document_type(&headers, b"%PDF-1.7"),
                other("application/pdf")
            );
            assert_eq!(
                document_type(&headers, b"PK\x03\x04"),
                other("application/octet-stream")
            );
        }
    }

    #[test]
    fn nosniff_never_finds_html() {
        let bare = headers(&[("x-content-type-options", " NoSniff ")]);
        assert_eq!(document_type(&bare, PAGE), text(None));
        let labelled = headers(&[
            ("x-content-type-options", "nosniff"),
            ("content-type", "text/plain"),
        ]);
        assert_eq!(document_type(&labelled, b"\x00\x01"), text(None));
    }

    #[test]
    fn binary_data_under_a_default_label_is_a_file() {
        assert_eq!(
            typed("text/plain", b"\x7fELF\x02\x01"),
            other("application/octet-stream")
        );
        // A byte-order mark says text, whatever follows.
        assert_eq!(typed("text/plain", b"\xff\xfea\x00"), text(None));
        // A label someone chose is believed.
        assert_eq!(
            typed("text/plain;charset=utf-8", b"\x00"),
            text(Some("utf-8"))
        );
    }

    #[test]
    fn repeated_types_use_the_last_usable_one() {
        assert_eq!(typed("text/html, text/plain", PAGE), text(None));
        assert_eq!(typed("text/plain, nonsense", PAGE), text(None));
        assert_eq!(
            typed("text/plain; x=\"a, text/html\"", PAGE),
            text(None),
            "a comma inside quotes separates nothing"
        );
    }

    #[test]
    fn dispositions() {
        let read = |value: &str| {
            let found = disposition(&headers(&[("content-disposition", value)]));
            (found.attachment, found.filename)
        };
        let named = |name: &str| Some(name.to_string());
        assert_eq!(disposition(&headers(&[])), Disposition::default());
        assert_eq!(read("inline"), (false, None));
        assert_eq!(read("filename=a.txt"), (false, named("a.txt")));
        assert_eq!(read("ATTACHMENT"), (true, None));
        assert_eq!(
            read("attachment; filename=\"a;\\\"b.txt\""),
            (true, named("a;\"b.txt"))
        );
        assert_eq!(
            read("attachment; filename=fallback.txt; filename*=UTF-8''na%C3%AFve.txt"),
            (true, named("na\u{ef}ve.txt"))
        );
        assert_eq!(
            read("attachment; filename*=UTF-8''bad%ZZ; filename=ok.txt"),
            (true, named("ok.txt"))
        );
    }
}
