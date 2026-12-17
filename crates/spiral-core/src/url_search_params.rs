//! `URLSearchParams` — the `application/x-www-form-urlencoded`
//! interface from WHATWG URL Standard §5 and §6.2.
//!
//! A `URLSearchParams` is an ordered list of `(name, value)` string
//! pairs. It parses a query string (the form `@input` of
//! [`Url::search_params`](super::Url::search_params)), supports the
//! IDL operations (`append`, `delete`, `get`, `get_all`, `has`,
//! `set`, `sort`, iteration), and serialises back with the
//! urlencoded serializer. Names and values are stored decoded;
//! percent-encoding happens only on serialisation.
//!
//! The IDL overloads with an optional second argument map onto
//! paired Rust methods: `delete(name)` / `delete_pair(name, value)`
//! and `has(name)` / `has_value(name, value)`.

use std::fmt;
use std::str::FromStr;

use super::url::percent_decode_bytes;

/// Percent-encode one urlencoded component (WHATWG URL §5.2): ASCII
/// alphanumerics and `*`, `-`, `.`, `_` pass through, space becomes
/// `+`, every other UTF-8 byte becomes `%XX` with uppercase hex.
fn encode_component(input: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(input.len());
    for &byte in input.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'*' | b'-' | b'.' | b'_' => {
                out.push(byte as char);
            }
            b' ' => out.push('+'),
            _ => {
                out.push('%');
                out.push(HEX[(byte >> 4) as usize] as char);
                out.push(HEX[(byte & 0x0F) as usize] as char);
            }
        }
    }
    out
}

/// Decode one urlencoded component (WHATWG URL §5.1): `+` becomes
/// space, percent-encoded bytes are decoded, and the result is
/// UTF-8 decoded lossily (invalid sequences become U+FFFD).
fn decode_component(input: &str) -> String {
    let spaced: Vec<u8> = input
        .bytes()
        .map(|b| if b == b'+' { b' ' } else { b })
        .collect();
    String::from_utf8_lossy(&percent_decode_bytes(&spaced)).into_owned()
}

/// An ordered list of urlencoded name/value pairs.
///
/// Construct with [`UrlSearchParams::parse`] (from a query string,
/// with or without a leading `?`), [`UrlSearchParams::new`], or
/// [`Url::search_params`](super::Url::search_params).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UrlSearchParams {
    pairs: Vec<(String, String)>,
}

impl UrlSearchParams {
    /// An empty parameter list.
    #[must_use]
    pub fn new() -> Self {
        Self { pairs: Vec::new() }
    }

    /// Parse a query string per the urlencoded parser (WHATWG URL
    /// §5.1). A single leading `?` is skipped, matching the IDL
    /// constructor. Empty sequences between `&` separators are
    /// skipped; a sequence without `=` has an empty value.
    #[must_use]
    pub fn parse(query: &str) -> Self {
        let query = query.strip_prefix('?').unwrap_or(query);
        let mut pairs = Vec::new();
        for sequence in query.split('&') {
            if sequence.is_empty() {
                continue;
            }
            let (name, value) = match sequence.find('=') {
                Some(eq) => (&sequence[..eq], &sequence[eq + 1..]),
                None => (sequence, ""),
            };
            pairs.push((decode_component(name), decode_component(value)));
        }
        Self { pairs }
    }

    /// Number of name/value pairs.
    #[must_use]
    pub fn len(&self) -> usize {
        self.pairs.len()
    }

    /// True when there are no pairs.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.pairs.is_empty()
    }

    /// Append a `(name, value)` pair, keeping any existing pairs
    /// with the same name. This is the IDL `append()`.
    pub fn append(&mut self, name: &str, value: &str) {
        self.pairs.push((name.to_string(), value.to_string()));
    }

    /// Set the value for `name`: if any pair has this name, the
    /// first such pair takes `value` and the rest are removed;
    /// otherwise a new pair is appended. This is the IDL `set()`.
    pub fn set(&mut self, name: &str, value: &str) {
        match self.pairs.iter().position(|(n, _)| n == name) {
            Some(pos) => {
                self.pairs[pos].1 = value.to_string();
                let mut first = true;
                self.pairs.retain(|(n, _)| {
                    if n == name {
                        let keep = first;
                        first = false;
                        keep
                    } else {
                        true
                    }
                });
            }
            None => self.pairs.push((name.to_string(), value.to_string())),
        }
    }

    /// Remove every pair whose name is `name`. This is the IDL
    /// `delete(name)`.
    pub fn delete(&mut self, name: &str) {
        self.pairs.retain(|(n, _)| n != name);
    }

    /// Remove every pair exactly matching `(name, value)`. This is
    /// the IDL `delete(name, value)` overload.
    pub fn delete_pair(&mut self, name: &str, value: &str) {
        self.pairs.retain(|(n, v)| !(n == name && v == value));
    }

    /// The first value bound to `name`, if any. This is the IDL
    /// `get()`.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&str> {
        self.pairs
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }

    /// Every value bound to `name`, in list order. This is the IDL
    /// `getAll()`.
    #[must_use]
    pub fn get_all(&self, name: &str) -> Vec<&str> {
        self.pairs
            .iter()
            .filter(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
            .collect()
    }

    /// True when any pair has this name. This is the IDL `has()`.
    #[must_use]
    pub fn has(&self, name: &str) -> bool {
        self.pairs.iter().any(|(n, _)| n == name)
    }

    /// True when any pair exactly matches `(name, value)`. This is
    /// the IDL `has(name, value)` overload.
    #[must_use]
    pub fn has_value(&self, name: &str, value: &str) -> bool {
        self.pairs.iter().any(|(n, v)| n == name && v == value)
    }

    /// Sort the pairs by name, stably, so pairs with equal names
    /// keep their relative order. This is the IDL `sort()`, which
    /// orders names by UTF-16 code units (§6.2) — not by Unicode
    /// scalar values: a non-BMP name (whose first surrogate is
    /// in U+D800..U+DBFF) sorts before a name starting in
    /// U+E000..U+FFFF.
    pub fn sort(&mut self) {
        self.pairs
            .sort_by(|a, b| a.0.encode_utf16().cmp(b.0.encode_utf16()));
    }

    /// Iterate over the `(name, value)` pairs in list order. This
    /// is the IDL `entries()` iterator.
    pub fn entries(&self) -> impl Iterator<Item = (&str, &str)> + '_ {
        self.pairs.iter().map(|(n, v)| (n.as_str(), v.as_str()))
    }

    /// Iterate over just the names, in list order. This is the IDL
    /// `keys()` iterator.
    pub fn keys(&self) -> impl Iterator<Item = &str> + '_ {
        self.pairs.iter().map(|(n, _)| n.as_str())
    }

    /// Iterate over just the values, in list order. This is the
    /// IDL `values()` iterator.
    pub fn values(&self) -> impl Iterator<Item = &str> + '_ {
        self.pairs.iter().map(|(_, v)| v.as_str())
    }

    /// Serialise with the urlencoded serializer (WHATWG URL §5.2):
    /// each pair becomes `name=value` with both components
    /// percent-encoded, joined by `&`.
    #[must_use]
    pub fn serialise(&self) -> String {
        let mut out = String::new();
        for (i, (name, value)) in self.pairs.iter().enumerate() {
            if i > 0 {
                out.push('&');
            }
            out.push_str(&encode_component(name));
            out.push('=');
            out.push_str(&encode_component(value));
        }
        out
    }
}

impl fmt::Display for UrlSearchParams {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.serialise())
    }
}

impl FromStr for UrlSearchParams {
    type Err = std::convert::Infallible;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Ok(Self::parse(s))
    }
}

impl IntoIterator for UrlSearchParams {
    type Item = (String, String);
    type IntoIter = std::vec::IntoIter<(String, String)>;

    fn into_iter(self) -> Self::IntoIter {
        self.pairs.into_iter()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::str::FromStr;

    #[test]
    fn parse_splits_on_ampersand_and_first_equals() {
        let params = UrlSearchParams::parse("a=1&b=two=2&c");
        assert_eq!(params.get("a"), Some("1"));
        assert_eq!(params.get("b"), Some("two=2"));
        assert_eq!(params.get("c"), Some(""));
    }

    #[test]
    fn parse_skips_empty_sequences_and_leading_question_mark() {
        let params = UrlSearchParams::parse("?a=1&&b=2&");
        assert_eq!(params.len(), 2);
        assert_eq!(params.get_all("a"), vec!["1"]);
        assert_eq!(params.get_all("b"), vec!["2"]);
    }

    #[test]
    fn parse_decodes_plus_and_percent_escapes() {
        let params = UrlSearchParams::parse("greeting=hello+world&city=M%C3%BCnchen");
        assert_eq!(params.get("greeting"), Some("hello world"));
        assert_eq!(params.get("city"), Some("München"));
    }

    #[test]
    fn parse_decodes_invalid_utf8_lossily() {
        let params = UrlSearchParams::parse("a=%FF");
        assert_eq!(params.get("a"), Some("\u{fffd}"));
    }

    #[test]
    fn append_and_get_all_preserve_order() {
        let mut params = UrlSearchParams::new();
        params.append("k", "1");
        params.append("k", "2");
        params.append("other", "x");
        assert_eq!(params.get("k"), Some("1"));
        assert_eq!(params.get_all("k"), vec!["1", "2"]);
        assert_eq!(params.get_all("missing"), Vec::<&str>::new());
    }

    #[test]
    fn set_replaces_first_and_drops_rest() {
        let mut params = UrlSearchParams::parse("k=1&x=9&k=2");
        params.set("k", "3");
        assert_eq!(params.get_all("k"), vec!["3"]);
        assert_eq!(params.get("x"), Some("9"));
        params.set("new", "v");
        assert_eq!(params.get("new"), Some("v"));
        assert_eq!(params.len(), 3);
    }

    #[test]
    fn delete_removes_by_name_and_pair() {
        let mut params = UrlSearchParams::parse("k=1&k=2&x=9");
        params.delete_pair("k", "1");
        assert_eq!(params.get_all("k"), vec!["2"]);
        params.delete("k");
        assert!(!params.has("k"));
        assert_eq!(params.get_all("x"), vec!["9"]);
    }

    #[test]
    fn has_and_has_value() {
        let params = UrlSearchParams::parse("k=1&k=2");
        assert!(params.has("k"));
        assert!(params.has_value("k", "2"));
        assert!(!params.has_value("k", "3"));
        assert!(!params.has("other"));
    }

    #[test]
    fn sort_is_stable_by_name() {
        let mut params = UrlSearchParams::parse("b=1&a=2&b=3");
        params.sort();
        let entries: Vec<(&str, &str)> = params.entries().collect();
        assert_eq!(entries, vec![("a", "2"), ("b", "1"), ("b", "3")]);
    }

    #[test]
    fn sort_orders_names_by_utf16_code_units() {
        // §6.2 compares UTF-16 code units: U+10000 encodes as
        // D800 DC00 and so sorts before U+E000, where Unicode
        // scalar order would place it after.
        let mut params = UrlSearchParams::new();
        params.append("\u{E000}", "bmp");
        params.append("\u{10000}", "non-bmp");
        params.sort();
        let entries: Vec<(&str, &str)> = params.entries().collect();
        assert_eq!(entries, vec![("\u{10000}", "non-bmp"), ("\u{E000}", "bmp")]);
    }

    #[test]
    fn iteration_covers_entries_keys_values_and_into_iter() {
        let params = UrlSearchParams::parse("a=1&b=2");
        let borrowed: Vec<(&str, &str)> = params.entries().collect();
        assert_eq!(borrowed, vec![("a", "1"), ("b", "2")]);
        assert_eq!(params.keys().collect::<Vec<_>>(), vec!["a", "b"]);
        assert_eq!(params.values().collect::<Vec<_>>(), vec!["1", "2"]);
        let owned: Vec<(String, String)> = params.into_iter().collect();
        assert_eq!(
            owned,
            vec![
                ("a".to_string(), "1".to_string()),
                ("b".to_string(), "2".to_string())
            ]
        );
    }

    #[test]
    fn serialise_percent_encodes_per_urlencoded_set() {
        let mut params = UrlSearchParams::new();
        params.append("a b", "x+y&z");
        params.append("tilde~", "München");
        params.append("safe*-._", "AZaz09");
        assert_eq!(
            params.serialise(),
            "a+b=x%2By%26z&tilde%7E=M%C3%BCnchen&safe*-._=AZaz09"
        );
        assert_eq!(params.to_string(), params.serialise());
    }

    #[test]
    fn serialise_parse_round_trip() {
        let mut params = UrlSearchParams::new();
        params.append("query", "hello world?");
        params.append("empty", "");
        params.append("percent", "100%");
        let reparsed = UrlSearchParams::parse(&params.serialise());
        assert_eq!(reparsed, params);
    }

    #[test]
    fn from_str_matches_parse() {
        let params = UrlSearchParams::from_str("?a=1").expect("infallible");
        assert_eq!(params.get("a"), Some("1"));
        assert_eq!(params, UrlSearchParams::parse("a=1"));
    }

    #[test]
    fn empty_is_empty() {
        let params = UrlSearchParams::parse("");
        assert!(params.is_empty());
        assert_eq!(params.len(), 0);
        assert_eq!(params.serialise(), "");
    }
}
