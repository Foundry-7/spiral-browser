//! Document-delivered meta policies (M2-11): `<meta http-equiv>`
//! extraction for Content-Security-Policy and Referrer-Policy.
//!
//! A `<meta http-equiv="Content-Security-Policy" content="…">`
//! in the document head delivers a policy with the same force
//! as the header for every directive except `frame-ancestors`,
//! `report-uri`/`report-to`, and `sandbox`, which the spec
//! forbids in meta delivery (they are ignored here, loudly:
//! the extraction reports them in [`MetaPolicyExtraction`]'s
//! `ignored_directives` so a page that believes it framed
//! itself with meta `frame-ancestors` is visibly unprotected).
//! A `<meta name="referrer" content="…">` similarly delivers
//! the document's referrer policy when the response header is
//! absent.
//!
//! The extraction walks the parsed DOM (the `spiral-fmt`
//! parse output), so this module is the one place the parser
//! crate knows about security delivery — the policy *meaning*
//! stays in `spiral-network::policy`, which this module does
//! not depend on (the dep arrow stays downward: `spiral-fmt`
//! depends on `spiral-core`/`spiral-dom` only). The returned
//! strings feed `ResponseSecurityHeaders` at the fetch layer.

use spiral_dom::Dom;

/// What one `<meta http-equiv>` extraction found.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MetaPolicyExtraction {
    /// Every `Content-Security-Policy` meta content value, in
    /// document order (each is an independent policy, as with
    /// multiple headers).
    pub csp_policies: Vec<String>,
    /// The `<meta name="referrer">` content value, when a
    /// referrer meta is present (last one wins, in document
    /// order — the spec's "first wins" applies to several
    /// metas naming the same policy? For referrer the
    /// element's content is read in order and the *last*
    /// recognised value applies; kept verbatim here and
    /// resolved by the policy layer).
    pub referrer_policy: Option<String>,
    /// Directive names that were delivered by meta but are
    /// forbidden there (`frame-ancestors`, `report-uri`,
    /// `report-to`, `sandbox`), in order of appearance.
    /// These are dropped from the delivered policies.
    pub ignored_directives: Vec<String>,
}

/// Directives the spec forbids in `<meta>` CSP delivery.
const META_FORBIDDEN_DIRECTIVES: &[&str] =
    &["frame-ancestors", "report-uri", "report-to", "sandbox"];

/// Extract meta-delivered policies from a parsed document.
/// Walks every `<meta>` descendant (document order) and reads
/// `http-equiv`/`name` + `content` attributes
/// case-insensitively.
#[must_use]
pub fn extract_meta_policies(dom: &Dom) -> MetaPolicyExtraction {
    let mut out = MetaPolicyExtraction::default();
    for (id, _) in dom.descendants(dom.root) {
        if dom.get_tag(id) != Some("meta") {
            continue;
        }
        let Some(attrs) = dom.get_attributes(id) else {
            continue;
        };
        let equiv = attribute_value(attrs, "http-equiv");
        let name = attribute_value(attrs, "name");
        let content = attribute_value(attrs, "content").unwrap_or("");
        if equiv.is_some_and(|v| v.eq_ignore_ascii_case("content-security-policy")) {
            let (kept, ignored) = strip_meta_forbidden_directives(content);
            out.csp_policies.push(kept);
            out.ignored_directives.extend(ignored);
        } else if name.is_some_and(|v| v.eq_ignore_ascii_case("referrer")) {
            out.referrer_policy = Some(content.to_string());
        }
    }
    out
}

fn attribute_value<'a>(attrs: &'a [(String, String)], name: &str) -> Option<&'a str> {
    attrs
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

/// Remove meta-forbidden directives from a CSP value,
/// returning `(kept_value, ignored_names)`. Kept directives
/// are re-serialised in written order; an all-forbidden value
/// yields an empty string (no policy).
fn strip_meta_forbidden_directives(value: &str) -> (String, Vec<String>) {
    let mut kept: Vec<String> = Vec::new();
    let mut ignored: Vec<String> = Vec::new();
    for part in value.split(';') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let directive_name = part
            .split_whitespace()
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        if META_FORBIDDEN_DIRECTIVES.contains(&directive_name.as_str()) {
            ignored.push(directive_name);
        } else {
            kept.push(part.to_string());
        }
    }
    (kept.join("; "), ignored)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn extract(html: &str) -> MetaPolicyExtraction {
        let dom = crate::parse_html(html).expect("parse");
        extract_meta_policies(&dom)
    }

    #[test]
    fn meta_csp_is_extracted_in_document_order() {
        let out = extract(
            "<html><head><meta http-equiv=\"Content-Security-Policy\" content=\"script-src 'self'\"><meta http-equiv=\"content-security-policy\" content=\"img-src https:\"></head><body></body></html>",
        );
        assert_eq!(out.csp_policies.len(), 2);
        assert_eq!(out.csp_policies[0], "script-src 'self'");
        assert_eq!(out.csp_policies[1], "img-src https:");
        assert!(out.ignored_directives.is_empty());
    }

    #[test]
    fn meta_forbidden_directives_are_dropped_and_reported() {
        let out = extract(
            "<html><head><meta http-equiv=\"Content-Security-Policy\" content=\"frame-ancestors 'none'; script-src 'self'; sandbox allow-scripts\"></head></html>",
        );
        assert_eq!(out.csp_policies, vec!["script-src 'self'".to_string()]);
        assert_eq!(
            out.ignored_directives,
            vec!["frame-ancestors".to_string(), "sandbox".to_string()]
        );
    }

    #[test]
    fn meta_referrer_is_extracted() {
        let out =
            extract("<html><head><meta name=\"referrer\" content=\"no-referrer\"></head></html>");
        assert_eq!(out.referrer_policy.as_deref(), Some("no-referrer"));
        assert!(out.csp_policies.is_empty());
    }

    #[test]
    fn no_meta_means_empty_extraction() {
        let out = extract("<html><head><title>x</title></head><body><p>hi</p></body></html>");
        assert!(out.csp_policies.is_empty());
        assert!(out.referrer_policy.is_none());
        assert!(out.ignored_directives.is_empty());
    }

    #[test]
    fn non_policy_metas_are_ignored() {
        let out = extract(
            "<html><head><meta name=\"viewport\" content=\"width=device-width\"><meta charset=\"utf-8\"></head></html>",
        );
        assert!(out.csp_policies.is_empty());
        assert!(out.referrer_policy.is_none());
    }
}
