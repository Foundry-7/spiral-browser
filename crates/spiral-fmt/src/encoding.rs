//! Byte-level encoding detection for HTML input (M2-12).
//!
//! `parse_html` takes a `&str`, which presumes the caller already
//! decoded. This module is the byte entry, following the WHATWG
//! order: BOM first, then a caller-supplied transport encoding
//! (the response `Content-Type` charset), then the `<meta>`
//! prescan of the first 1024 bytes (WHATWG HTML §13.2.3.3), then
//! UTF-8 — decoded with `encoding_rs`, so label matching
//! (including the canonicalisations, e.g. ISO-8859-1 →
//! windows-1252) is the Encoding Standard's, not ours.
//!
//! The prescan is implemented here from the spec text:
//! comments are skipped, then `<meta` start tags are examined
//! for a `charset` attribute or an
//! `http-equiv="Content-Type"` + `content` pair. A meta-declared
//! UTF-16 encoding becomes UTF-8 (the prescanned bytes are
//! ASCII-compatible by construction, so a UTF-16 declaration is
//! necessarily wrong); an unrecognised or replacement label
//! keeps the scan going, as the spec requires. Decoding is
//! replacement-tolerant (invalid sequences become U+FFFD), as
//! the Encoding Standard requires for HTML — except when no
//! encoding was declared at all and the bytes are not valid
//! UTF-8: then decoding falls back to windows-1252 (the legacy
//! default) instead of showing replacement marks.

use encoding_rs::Encoding;

/// The encoding detected for a byte stream, plus whether a BOM
/// decided it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DetectedEncoding {
    /// Canonical encoding name (`encoding_rs` `name()`), e.g.
    /// `windows-1252`, `UTF-8`, `Shift_JIS`.
    pub name: &'static str,
    /// Whether detection came from a byte-order mark.
    pub from_bom: bool,
}

fn detected(encoding: &'static Encoding, from_bom: bool) -> DetectedEncoding {
    DetectedEncoding {
        name: encoding.name(),
        from_bom,
    }
}

/// Encoding the WHATWG prescan picks for `bytes` on its own (BOM
/// first, then `<meta>`), ignoring any transport encoding.
/// `None` when neither decides (the caller then applies the
/// transport encoding or the UTF-8 default).
#[must_use]
pub fn prescan_encoding(bytes: &[u8]) -> Option<DetectedEncoding> {
    if let Some((encoding, _)) = Encoding::for_bom(bytes) {
        return Some(detected(encoding, true));
    }
    prescan_meta(bytes).map(|encoding| detected(encoding, false))
}

/// Decode plain text, which has no `<meta>` to consult: byte-order
/// mark, then `transport_encoding`, then UTF-8.
#[must_use]
pub fn decode_text_bytes(bytes: &[u8], transport_encoding: Option<&str>) -> String {
    transport_encoding
        .and_then(|label| Encoding::for_label(label.as_bytes()))
        .unwrap_or(encoding_rs::UTF_8)
        .decode(bytes)
        .0
        .into_owned()
}

/// Decode `bytes` to text: BOM, then `transport_encoding` (a
/// `Content-Type` charset label; unrecognised labels are ignored
/// per the standard's label matching), then `<meta>` prescan, then
/// UTF-8. Returns the decoded text with the
/// detected encoding and whether any replacement characters
/// were produced.
///
/// Unlike the prescan, the transport path does not remap a
/// UTF-16 label to UTF-8: a `Content-Type` charset is the
/// server's authoritative declaration for the full byte
/// stream, so `charset=utf-16le` there decodes as UTF-16LE
/// (`encoding_rs`). The prescan-only UTF-16→UTF-8 remap
/// exists because prescanned bytes are ASCII-compatible by
/// construction (see the module docs).
pub fn decode_html_bytes(
    bytes: &[u8],
    transport_encoding: Option<&str>,
) -> (String, DetectedEncoding, bool) {
    if let Some((encoding, bom_len)) = Encoding::for_bom(bytes) {
        let (text, _, had_errors) = encoding.decode(&bytes[bom_len..]);
        return (text.into_owned(), detected(encoding, true), had_errors);
    }
    let decided = transport_encoding
        .and_then(|label| Encoding::for_label(label.as_bytes()))
        .or_else(|| prescan_meta(bytes));
    let Some(encoding) = decided else {
        // Nothing declared the encoding: UTF-8 first, and when the
        // bytes are not valid UTF-8, windows-1252 as the legacy
        // fallback instead of replacement characters.
        let (text, _, had_errors) = encoding_rs::UTF_8.decode(bytes);
        if had_errors {
            let fallback = encoding_rs::WINDOWS_1252;
            let (text, _, _) = fallback.decode(bytes);
            return (text.into_owned(), detected(fallback, false), false);
        }
        return (
            text.into_owned(),
            detected(encoding_rs::UTF_8, false),
            false,
        );
    };
    let (text, _, had_errors) = encoding.decode(bytes);
    (text.into_owned(), detected(encoding, false), had_errors)
}

// ---------------------------------------------------------------------------
// WHATWG HTML §13.2.3.3 prescan
// ---------------------------------------------------------------------------

/// The first 1024 bytes the prescan examines.
const PRESCAN_LIMIT: usize = 1024;

fn is_html_space(byte: u8) -> bool {
    matches!(byte, b'\t' | b'\n' | 0x0C | b'\r' | b' ')
}

fn eq_ascii_case_insensitive(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.eq_ignore_ascii_case(y))
}

/// Whether the meta-declared value `label` resolves to a usable
/// encoding for the prescan: a known label whose encoding is
/// neither the replacement encoding nor UTF-16 (which becomes
/// UTF-8 here, per spec).
fn meta_label_encoding(label: &[u8]) -> Option<&'static Encoding> {
    let encoding = Encoding::for_label(label)?;
    if std::ptr::eq(encoding, encoding_rs::REPLACEMENT) {
        return None;
    }
    if std::ptr::eq(encoding, encoding_rs::UTF_16LE)
        || std::ptr::eq(encoding, encoding_rs::UTF_16BE)
    {
        return Some(encoding_rs::UTF_8);
    }
    Some(encoding)
}

/// Extract a charset label from a `<meta content>` value: find
/// `charset` (case-insensitive), skip whitespace, expect `=`,
/// skip whitespace, then read the label (quoted, or up to
/// whitespace/`;`/quote/end) — the "extract a character
/// encoding from a meta element" algorithm.
fn charset_from_content(content: &[u8]) -> Option<&[u8]> {
    let mut i = 0;
    while i + 7 <= content.len() {
        if eq_ascii_case_insensitive(&content[i..i + 7], b"charset") {
            let mut j = i + 7;
            while j < content.len() && is_html_space(content[j]) {
                j += 1;
            }
            if j < content.len() && content[j] == b'=' {
                j += 1;
                while j < content.len() && is_html_space(content[j]) {
                    j += 1;
                }
                if j >= content.len() {
                    return None;
                }
                if content[j] == b'"' || content[j] == b'\'' {
                    let quote = content[j];
                    let start = j + 1;
                    let mut end = start;
                    while end < content.len() && content[end] != quote {
                        end += 1;
                    }
                    return Some(&content[start..end]);
                }
                let start = j;
                let mut end = start;
                while end < content.len()
                    && !is_html_space(content[end])
                    && content[end] != b';'
                    && content[end] != b'"'
                    && content[end] != b'\''
                {
                    end += 1;
                }
                if end > start {
                    return Some(&content[start..end]);
                }
                return None;
            }
        }
        i += 1;
    }
    None
}

/// Parse the attributes of one `<meta …>` tag starting just
/// after the tag name, returning the first usable declared
/// encoding, if any. `end` is the prescan bound.
fn meta_tag_encoding(bytes: &[u8], mut pos: usize, end: usize) -> Option<&'static Encoding> {
    let mut charset: Option<Vec<u8>> = None;
    let mut http_equiv: Option<Vec<u8>> = None;
    let mut content: Option<Vec<u8>> = None;
    loop {
        // Skip whitespace and stray slashes between attributes.
        while pos < end && (is_html_space(bytes[pos]) || bytes[pos] == b'/') {
            pos += 1;
        }
        if pos >= end || bytes[pos] == b'>' {
            break;
        }
        // Attribute name: up to `=`, whitespace, `/`, or `>`.
        let name_start = pos;
        while pos < end
            && bytes[pos] != b'='
            && !is_html_space(bytes[pos])
            && bytes[pos] != b'/'
            && bytes[pos] != b'>'
        {
            pos += 1;
        }
        let name = &bytes[name_start..pos];
        while pos < end && is_html_space(bytes[pos]) {
            pos += 1;
        }
        let mut value: Vec<u8> = Vec::new();
        if pos < end && bytes[pos] == b'=' {
            pos += 1;
            while pos < end && is_html_space(bytes[pos]) {
                pos += 1;
            }
            if pos < end && (bytes[pos] == b'"' || bytes[pos] == b'\'') {
                let quote = bytes[pos];
                pos += 1;
                let value_start = pos;
                while pos < end && bytes[pos] != quote {
                    pos += 1;
                }
                value = bytes[value_start..pos].to_vec();
                if pos < end {
                    pos += 1; // closing quote
                }
            } else {
                let value_start = pos;
                while pos < end && !is_html_space(bytes[pos]) && bytes[pos] != b'>' {
                    pos += 1;
                }
                value = bytes[value_start..pos].to_vec();
            }
        }
        if eq_ascii_case_insensitive(name, b"charset") && charset.is_none() {
            charset = Some(value);
        } else if eq_ascii_case_insensitive(name, b"http-equiv") && http_equiv.is_none() {
            http_equiv = Some(value);
        } else if eq_ascii_case_insensitive(name, b"content") && content.is_none() {
            content = Some(value);
        }
    }
    if let Some(label) = &charset {
        if let Some(encoding) = meta_label_encoding(label) {
            return Some(encoding);
        }
    }
    if let (Some(equiv), Some(body)) = (&http_equiv, &content) {
        if eq_ascii_case_insensitive(equiv, b"content-type") {
            if let Some(label) = charset_from_content(body) {
                if let Some(encoding) = meta_label_encoding(label) {
                    return Some(encoding);
                }
            }
        }
    }
    None
}

/// The `<meta>` prescan: scan the first [`PRESCAN_LIMIT`] bytes
/// for a meta element declaring a usable encoding.
fn prescan_meta(bytes: &[u8]) -> Option<&'static Encoding> {
    let end = bytes.len().min(PRESCAN_LIMIT);
    let mut pos = 0usize;
    while pos < end {
        if bytes[pos] != b'<' {
            pos += 1;
            continue;
        }
        // Comments are skipped wholesale.
        if pos + 4 <= end && &bytes[pos..pos + 4] == b"<!--" {
            let offset = find_subslice(&bytes[pos + 4..end], b"-->")?;
            pos += 4 + offset + 3;
            continue;
        }
        // `<meta` followed by whitespace or `/`.
        if pos + 6 <= end
            && eq_ascii_case_insensitive(&bytes[pos + 1..pos + 5], b"meta")
            && (is_html_space(bytes[pos + 5]) || bytes[pos + 5] == b'/')
        {
            if let Some(encoding) = meta_tag_encoding(bytes, pos + 5, end) {
                return Some(encoding);
            }
        }
        pos += 1;
    }
    None
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf8_bom_wins_over_meta_and_transport() {
        let mut bytes = vec![0xEF, 0xBB, 0xBF];
        bytes.extend_from_slice(b"<meta charset=\"windows-1252\">caf\xc3\xa9");
        let (text, detected, had_errors) = decode_html_bytes(&bytes, Some("shift_jis"));
        assert!(detected.from_bom);
        assert_eq!(detected.name, "UTF-8");
        assert!(text.contains("café"), "decoded: {text:?}");
        assert!(!had_errors);
    }

    #[test]
    fn meta_charset_decides_without_bom() {
        let bytes =
            b"<html><head><meta charset=\"windows-1252\"></head><body>caf\xe9</body></html>";
        let (text, detected, had_errors) = decode_html_bytes(bytes, None);
        assert!(!detected.from_bom);
        assert_eq!(detected.name, "windows-1252");
        assert!(text.contains('é'), "decoded: {text:?}");
        assert!(!had_errors);
        // An unknown header label decides nothing.
        let (_, detected, _) = decode_html_bytes(bytes, Some("bogus"));
        assert_eq!(detected.name, "windows-1252");
    }

    #[test]
    fn the_transport_charset_beats_meta() {
        let bytes = "<meta charset=\"windows-1252\">café".as_bytes();
        let (text, detected, _) = decode_html_bytes(bytes, Some("utf-8"));
        assert_eq!(detected.name, "UTF-8");
        assert!(text.contains("café"), "decoded: {text:?}");
    }

    #[test]
    fn plain_text_ignores_meta() {
        let latin = b"<meta charset=\"utf-8\">caf\xe9";
        assert!(decode_text_bytes(latin, Some("latin1")).ends_with("café"));
        let cyrillic = "<meta charset=\"koi8-r\">é";
        assert_eq!(decode_text_bytes(cyrillic.as_bytes(), None), cyrillic);
        assert_eq!(decode_text_bytes(b"\xff\xfea\0", Some("utf-8")), "a");
    }

    #[test]
    fn meta_http_equiv_charset_is_prescanned() {
        let bytes =
            b"<meta http-equiv=\"Content-Type\" content=\"text/html; charset=iso-8859-2\">caf\xb1";
        let (text, detected, _) = decode_html_bytes(bytes, None);
        assert_eq!(detected.name, "ISO-8859-2");
        assert!(text.contains('ą'), "decoded: {text:?}");
    }

    #[test]
    fn commented_out_meta_is_skipped() {
        let mut bytes =
            b"<!-- <meta charset=\"shift_jis\"> --><meta charset=\"windows-1252\">caf".to_vec();
        bytes.push(0xE9);
        let (text, detected, _) = decode_html_bytes(&bytes, None);
        assert_eq!(detected.name, "windows-1252");
        assert!(text.contains('é'), "decoded: {text:?}");
    }

    #[test]
    fn utf16_meta_becomes_utf8() {
        let bytes = b"<meta charset=\"utf-16le\"><p>caf\xc3\xa9</p>";
        let (text, detected, _) = decode_html_bytes(bytes, None);
        assert_eq!(detected.name, "UTF-8");
        assert!(text.contains("café"), "decoded: {text:?}");
    }

    #[test]
    fn bogus_meta_label_keeps_scanning() {
        let bytes = b"<meta charset=\"bogus-enc\"><meta charset=\"windows-1252\">caf\xe9";
        let (text, detected, _) = decode_html_bytes(bytes, None);
        assert_eq!(detected.name, "windows-1252");
        assert!(text.contains('é'), "decoded: {text:?}");
    }

    #[test]
    fn transport_encoding_applies_when_no_bom_or_meta() {
        let (text, detected, _) = decode_html_bytes(b"caf\xe9", Some("ISO-8859-1"));
        // ISO-8859-1 labels resolve to windows-1252 per the Encoding Standard.
        assert_eq!(detected.name, "windows-1252");
        assert!(text.contains('é'), "decoded: {text:?}");
    }

    #[test]
    fn transport_utf16_decodes_as_utf16_unlike_prescan() {
        // "café" in UTF-16LE without a BOM; no meta declares an
        // encoding, so the transport label decides — unlike the
        // prescan path, it is honoured as UTF-16LE.
        let bytes: Vec<u8> = "café"
            .encode_utf16()
            .flat_map(|unit| unit.to_le_bytes())
            .collect();
        let (text, detected, _) = decode_html_bytes(&bytes, Some("utf-16le"));
        assert_eq!(detected.name, "UTF-16LE");
        assert_eq!(text, "café");
    }

    #[test]
    fn unrecognised_transport_label_falls_back_to_utf8() {
        let (text, detected, had_errors) =
            decode_html_bytes("café".as_bytes(), Some("x-not-an-encoding"));
        assert_eq!(detected.name, "UTF-8");
        assert_eq!(text, "café");
        assert!(!had_errors);
    }

    #[test]
    fn undeclared_invalid_utf8_falls_back_to_windows1252() {
        // No BOM, no transport label, no meta: invalid UTF-8 falls
        // back to windows-1252 rather than U+FFFD.
        let (text, detected, had_errors) = decode_html_bytes(b"a\xffb", None);
        assert_eq!(detected.name, "windows-1252");
        assert_eq!(text, "aÿb");
        assert!(!had_errors);
        // Valid UTF-8 with no declaration stays UTF-8.
        let (text, detected, had_errors) = decode_html_bytes("café".as_bytes(), None);
        assert_eq!(detected.name, "UTF-8");
        assert_eq!(text, "café");
        assert!(!had_errors);
    }

    #[test]
    fn declared_utf8_keeps_replacement_on_error() {
        // A declared encoding is honoured as-is: invalid sequences
        // under a declared UTF-8 become replacement characters.
        let (text, detected, had_errors) = decode_html_bytes(b"a\xffb", Some("utf-8"));
        assert_eq!(detected.name, "UTF-8");
        assert_eq!(text, "a\u{fffd}b");
        assert!(had_errors);
    }

    #[test]
    fn prescan_reports_meta_without_decoding() {
        let found = prescan_encoding(b"<meta charset=\"utf-16le\">x").expect("meta decides");
        assert!(!found.from_bom);
        assert_eq!(found.name, "UTF-8");
        assert!(prescan_encoding(b"plain ascii").is_none());
    }

    #[test]
    fn parse_html_bytes_decodes_end_to_end() {
        let bytes =
            b"<html><head><meta charset=\"windows-1252\"></head><body><p>caf\xe9</p></body></html>";
        let dom = crate::parse_html_bytes(bytes, None).expect("parse");
        let text_nodes: Vec<String> = dom
            .descendants(dom.root)
            .filter_map(|(id, _)| dom.get_text(id).map(|t| t.content.clone()))
            .collect();
        assert!(
            text_nodes.iter().any(|t| t.contains('é')),
            "text nodes: {text_nodes:?}"
        );
    }

    #[test]
    fn parse_html_fragment_bytes_decodes() {
        let mut dom = spiral_dom::Dom::new();
        let ctx = dom.create_element("div");
        dom.append_child(dom.root, ctx).unwrap();
        let mut bytes = b"<meta charset=\"windows-1252\"><span>caf".to_vec();
        bytes.push(0xE9);
        bytes.extend_from_slice(b"</span>");
        let frag =
            crate::parse_html_fragment_bytes(&dom, ctx, &bytes, None).expect("fragment parse");
        let text_nodes: Vec<String> = frag
            .dom
            .descendants(frag.dom.root)
            .filter_map(|(id, _)| frag.dom.get_text(id).map(|t| t.content.clone()))
            .collect();
        assert!(
            text_nodes.iter().any(|t| t.contains('é')),
            "text nodes: {text_nodes:?}"
        );
    }
}
