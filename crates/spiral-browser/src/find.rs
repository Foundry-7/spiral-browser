//! Find-in-page over the stored DOM (M3-02).
//!
//! Matching is a case-insensitive substring search over visible
//! text nodes in document order (skipping `display: none`
//! subtrees such as `title`, `style`, `script` and hidden
//! elements, M3-42). Folding is ASCII-only (documented
//! limitation): non-ASCII case folding can change byte
//! lengths, which would corrupt match offsets; full Unicode
//! folding arrives with the M2-12 text module's segmentation
//! in a later plumbing pass. Matches never span text nodes —
//! the DOM stores text per node and the shell has no joined
//! text model yet. Overlapping occurrences within one node
//! are reported left-to-right, non-overlapping (the way
//! browsers enumerate find results).

use spiral_dom::{Dom, NodeId, NodeKind};
use spiral_fmt::Stylesheet;
use spiral_gyre::ResolvedStyle;

/// One find result: the text node it landed in and the byte
/// range within that node's content.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FindMatch {
    /// Text node containing the match.
    pub node: NodeId,
    /// Byte offset of the match start in the node's content.
    pub start: usize,
    /// Byte offset one past the match end.
    pub end: usize,
}

/// All matches for `query` in `dom`, in document order, using
/// in-document `<style>` blocks and UA defaults. An empty
/// query matches nothing (browsers clear find results on
/// empty input rather than highlighting every position).
#[must_use]
pub fn find_in_dom(dom: &Dom, query: &str) -> Vec<FindMatch> {
    if query.is_empty() {
        return Vec::new();
    }
    let stylesheet = collect_inline_stylesheet(dom);
    find_in_dom_with_stylesheet(dom, &stylesheet, query)
}

/// All matches for `query` in `dom`, in document order,
/// resolving `display: none` against `stylesheet` (used when
/// the caller holds the page's retained stylesheet, including
/// linked and `@import` sheets).
#[must_use]
pub fn find_in_dom_with_stylesheet(
    dom: &Dom,
    stylesheet: &Stylesheet,
    query: &str,
) -> Vec<FindMatch> {
    if query.is_empty() {
        return Vec::new();
    }
    let needle = query.to_ascii_lowercase();
    let mut nodes = Vec::new();
    collect_text_nodes(dom, dom.root, stylesheet, &mut nodes);
    let mut matches = Vec::new();
    for node in nodes {
        let Some(text) = dom.get_text(node).map(|text| text.content.as_str()) else {
            continue;
        };
        let haystack = text.to_ascii_lowercase();
        let mut from = 0usize;
        while from + needle.len() <= haystack.len() {
            match haystack[from..].find(&needle) {
                Some(offset) => {
                    let start = from + offset;
                    matches.push(FindMatch {
                        node,
                        start,
                        end: start + needle.len(),
                    });
                    from = start + needle.len().max(1);
                }
                None => break,
            }
        }
    }
    matches
}

fn collect_inline_stylesheet(dom: &Dom) -> Stylesheet {
    let mut sheet = Stylesheet::default();
    collect_inline_stylesheet_into(dom, dom.root, &mut sheet);
    sheet
}

fn collect_inline_stylesheet_into(dom: &Dom, root: NodeId, sheet: &mut Stylesheet) {
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        let tag = dom.get_tag(id).unwrap_or_default();
        if tag.eq_ignore_ascii_case("style")
            && css_type_applies(dom, id)
            && style_media_applies(dom.get_attribute(id, "media"))
        {
            let mut css = String::new();
            collect_element_text(dom, id, &mut css);
            for chunk in split_css_rules(&css) {
                if let Ok(parsed) = spiral_fmt::parse_css(&chunk) {
                    sheet.rules.extend(parsed.rules);
                }
            }
        }
        let children = dom.child_node_list(id).resolve(dom);
        stack.extend(children.into_iter().rev());
    }
}

fn collect_element_text(dom: &Dom, root: NodeId, out: &mut String) {
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        if let Some(text) = dom.get_text(id) {
            out.push_str(&text.content);
            continue;
        }
        let children = dom.child_node_list(id).resolve(dom);
        stack.extend(children.into_iter().rev());
    }
}

/// Whether a `<style>` element's `type` attribute allows CSS:
/// absent or empty (the default), or `text/css`.
fn css_type_applies(dom: &Dom, id: NodeId) -> bool {
    let ty = dom
        .get_attribute(id, "type")
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    ty.is_empty() || ty == "text/css"
}

/// Whether a `<style media>` value selects this (screen-like)
/// rendering: absent/empty, or a comma list containing `all`
/// or `screen`.
fn style_media_applies(media: Option<&str>) -> bool {
    let Some(media) = media.map(str::trim) else {
        return true;
    };
    if media.is_empty() {
        return true;
    }
    media
        .split(',')
        .any(|token| matches!(token.trim().to_ascii_lowercase().as_str(), "all" | "screen"))
}

/// Split stylesheet text into top-level rule chunks so one
/// unsupported construct (such as `@font-face` or `@keyframes`)
/// fails alone instead of discarding the whole `<style>` block.
fn split_css_rules(css: &str) -> Vec<String> {
    let bytes = css.as_bytes();
    let mut chunks = Vec::new();
    let mut start = 0usize;
    let mut depth = 0usize;
    let mut quote: Option<u8> = None;
    let mut escaped = false;
    let mut in_comment = false;
    let mut i = 0usize;
    while i < bytes.len() {
        let byte = bytes[i];
        if in_comment {
            if byte == b'*' && bytes.get(i + 1) == Some(&b'/') {
                in_comment = false;
                i += 2;
                continue;
            }
            i += 1;
            continue;
        }
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        match byte {
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                in_comment = true;
                i += 2;
                continue;
            }
            b'"' | b'\'' => quote = Some(byte),
            b'{' => depth += 1,
            b'}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    chunks.push(css[start..=i].to_string());
                    start = i + 1;
                }
            }
            b';' if depth == 0 => {
                chunks.push(css[start..=i].to_string());
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    if start < bytes.len() && !css[start..].trim().is_empty() {
        chunks.push(css[start..].to_string());
    }
    chunks
}

fn collect_text_nodes(dom: &Dom, root: NodeId, stylesheet: &Stylesheet, out: &mut Vec<NodeId>) {
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        if dom.node_kind(id) == Some(NodeKind::Element)
            && ResolvedStyle::resolve(dom, id, stylesheet).display == "none"
        {
            continue;
        }
        if dom.node_kind(id) == Some(NodeKind::Text) {
            out.push(id);
        }
        let children = dom.child_node_list(id).resolve(dom);
        stack.extend(children.into_iter().rev());
    }
}

/// Find state for one stored page: the active query, its
/// matches, and the current match position cycling with
/// next/previous like browser find bars.
#[derive(Clone, Debug, Default)]
pub struct FindSession {
    query: String,
    matches: Vec<FindMatch>,
    current: Option<usize>,
}

impl FindSession {
    /// A fresh session with no query and no matches.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The active query (empty = find inactive/cleared).
    #[must_use]
    pub fn query(&self) -> &str {
        &self.query
    }

    /// All matches for the active query.
    #[must_use]
    pub fn matches(&self) -> &[FindMatch] {
        &self.matches
    }

    /// Index of the current match, if any.
    #[must_use]
    pub fn current_index(&self) -> Option<usize> {
        self.current
    }

    /// The current match, if any.
    #[must_use]
    pub fn current_match(&self) -> Option<FindMatch> {
        self.current.map(|index| self.matches[index])
    }

    /// Display pair for a find bar: 1-based current position
    /// (`0` when no match is current) and total matches.
    #[must_use]
    pub fn status(&self) -> (usize, usize) {
        (
            self.current.map_or(0, |index| index + 1),
            self.matches.len(),
        )
    }

    /// Run `query` against `dom`, replacing any previous find.
    /// The first match becomes current (browser behaviour on
    /// typing a query). Returns the match count.
    pub fn set_query(&mut self, dom: &Dom, query: impl Into<String>) -> usize {
        self.query = query.into();
        self.matches = find_in_dom(dom, &self.query);
        self.current = if self.matches.is_empty() {
            None
        } else {
            Some(0)
        };
        self.matches.len()
    }

    /// Run `query` against `dom` using an explicit `stylesheet`
    /// (such as the renderer's retained page stylesheet),
    /// replacing any previous find.
    pub fn set_query_with_stylesheet(
        &mut self,
        dom: &Dom,
        stylesheet: &Stylesheet,
        query: impl Into<String>,
    ) -> usize {
        self.query = query.into();
        self.matches = find_in_dom_with_stylesheet(dom, stylesheet, &self.query);
        self.current = if self.matches.is_empty() {
            None
        } else {
            Some(0)
        };
        self.matches.len()
    }

    /// Advance to the next match, wrapping past the end.
    /// Returns the new current match, if any exist.
    pub fn next_match(&mut self) -> Option<FindMatch> {
        let index = self.current?;
        self.current = Some((index + 1) % self.matches.len());
        self.current_match()
    }

    /// Step to the previous match, wrapping past the start.
    /// Returns the new current match, if any exist.
    pub fn previous_match(&mut self) -> Option<FindMatch> {
        let index = self.current?;
        self.current = Some((index + self.matches.len() - 1) % self.matches.len());
        self.current_match()
    }

    /// Clear query, matches and position (page changed, or
    /// find bar closed).
    pub fn clear(&mut self) {
        self.query.clear();
        self.matches.clear();
        self.current = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dom() -> Dom {
        spiral_fmt::parse_html(
            "<html><head><title>Find Fixture</title></head><body>\
             <p>Alpha beta alpha</p><div><span>ALPHA again</span> tail alpha</div>\
             </body></html>",
        )
        .expect("parse")
    }

    #[test]
    fn find_matches_case_insensitively_in_document_order() {
        let dom = dom();
        let matches = find_in_dom(&dom, "alpha");
        // title "Find Fixture" has no alpha; body: "Alpha beta
        // alpha" (2), "ALPHA again" (1), " tail alpha" (1).
        assert_eq!(matches.len(), 4);
        assert_eq!(matches[0].start, 0);
        assert_eq!(matches[0].end, 5);
        // Spans in one node read left-to-right.
        assert!(matches[1].node == matches[0].node);
        assert!(matches[1].start > matches[0].start);
        for found in &matches {
            let text = dom.get_text(found.node).expect("text node");
            assert_eq!(
                text.content[found.start..found.end].to_ascii_lowercase(),
                "alpha"
            );
        }
    }

    #[test]
    fn find_empty_query_and_absent_query_match_nothing() {
        let dom = dom();
        assert!(find_in_dom(&dom, "").is_empty());
        assert!(find_in_dom(&dom, "zzz-not-present").is_empty());
    }

    #[test]
    fn session_cycles_next_previous_with_wrap() {
        let dom = dom();
        let mut session = FindSession::new();
        assert_eq!(session.set_query(&dom, "alpha"), 4);
        assert_eq!(session.status(), (1, 4));
        let first = session.current_match().expect("current");
        session.next_match();
        session.next_match();
        session.next_match();
        assert_eq!(session.status(), (4, 4));
        // Wrap past the end returns to the first match.
        assert_eq!(session.next_match(), Some(first));
        // And previous wraps back past the start.
        session.previous_match();
        assert_eq!(session.status(), (4, 4));
        session.clear();
        assert_eq!(session.status(), (0, 0));
        assert_eq!(session.next_match(), None);
    }

    #[test]
    fn session_requery_resets_position() {
        let dom = dom();
        let mut session = FindSession::new();
        session.set_query(&dom, "alpha");
        session.next_match();
        session.set_query(&dom, "beta");
        assert_eq!(session.status(), (1, 1));
        assert_eq!(session.query(), "beta");
    }

    #[test]
    fn find_skips_hidden_text() {
        let dom = spiral_fmt::parse_html(
            "<html><head>\
             <title>Needle in title</title>\
             <style>.hidden { display: none; } /* needle in style */</style>\
             <script>const x = 'needle in script';</script>\
             </head><body>\
             <div style=\"display: none\"><span>needle in inline hidden</span></div>\
             <p class=\"hidden\">needle in class hidden</p>\
             <template>needle in template</template>\
             <p>Visible needle in body</p>\
             </body></html>",
        )
        .expect("parse");

        let matches = find_in_dom(&dom, "needle");
        assert_eq!(matches.len(), 1);
        let text = dom.get_text(matches[0].node).expect("text node");
        assert_eq!(text.content, "Visible needle in body");

        let mut session = FindSession::new();
        assert_eq!(session.set_query(&dom, "needle"), 1);
        assert_eq!(session.status(), (1, 1));
    }

    #[test]
    fn find_recovers_valid_rules_around_unsupported_at_rules() {
        let dom = spiral_fmt::parse_html(
            "<html><head><style>\
             @font-face { font-family: X; src: url(x.woff2); }\
             .hidden { display: none; }\
             @keyframes fade { 0% { opacity: 0; } 100% { opacity: 1; } }\
             </style></head><body>\
             <p class=\"hidden\">hidden needle</p>\
             <p>visible needle</p>\
             </body></html>",
        )
        .expect("parse");

        let matches = find_in_dom(&dom, "needle");
        assert_eq!(matches.len(), 1);
        let text = dom.get_text(matches[0].node).expect("text node");
        assert_eq!(text.content, "visible needle");
    }

    #[test]
    fn find_ignores_non_css_and_non_screen_style_blocks() {
        let dom = spiral_fmt::parse_html(
            "<html><head>\
             <style type=\"text/plain\">.hidden-type { display: none; }</style>\
             <style media=\"print\">.hidden-media { display: none; }</style>\
             <style media=\"print, screen\">.hidden-screen { display: none; }</style>\
             </head><body>\
             <p class=\"hidden-type\">needle type</p>\
             <p class=\"hidden-media\">needle media</p>\
             <p class=\"hidden-screen\">needle screen</p>\
             </body></html>",
        )
        .expect("parse");

        let matches = find_in_dom(&dom, "needle");
        assert_eq!(matches.len(), 2);
        let texts: Vec<&str> = matches
            .iter()
            .map(|m| dom.get_text(m.node).expect("text node").content.as_str())
            .collect();
        assert_eq!(texts, vec!["needle type", "needle media"]);
    }

    #[test]
    fn find_with_stylesheet_skips_external_hidden_text() {
        let dom = spiral_fmt::parse_html(
            "<html><head><link rel=\"stylesheet\" href=\"/s.css\"></head>\
             <body>\
             <p class=\"ext-hidden\">hidden needle</p>\
             <p>visible needle</p>\
             </body></html>",
        )
        .expect("parse");
        let sheet = spiral_fmt::parse_css(".ext-hidden { display: none; }").expect("css");

        let matches = find_in_dom_with_stylesheet(&dom, &sheet, "needle");
        assert_eq!(matches.len(), 1);
        let text = dom.get_text(matches[0].node).expect("text node");
        assert_eq!(text.content, "visible needle");

        let mut session = FindSession::new();
        assert_eq!(session.set_query_with_stylesheet(&dom, &sheet, "needle"), 1);
        assert_eq!(session.status(), (1, 1));
    }
}
