//! Find-in-page over the stored DOM (M3-02).
//!
//! Matching is a case-insensitive substring search over text
//! nodes in document order. Folding is ASCII-only (documented
//! limitation): non-ASCII case folding can change byte
//! lengths, which would corrupt match offsets; full Unicode
//! folding arrives with the M2-12 text module's segmentation
//! in a later plumbing pass. Matches never span text nodes —
//! the DOM stores text per node and the shell has no joined
//! text model yet. Overlapping occurrences within one node
//! are reported left-to-right, non-overlapping (the way
//! browsers enumerate find results).

use spiral_dom::{Dom, NodeId, NodeKind};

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

/// All matches for `query` in `dom`, in document order. An
/// empty query matches nothing (browsers clear find results
/// on empty input rather than highlighting every position).
#[must_use]
pub fn find_in_dom(dom: &Dom, query: &str) -> Vec<FindMatch> {
    if query.is_empty() {
        return Vec::new();
    }
    let needle = query.to_ascii_lowercase();
    let mut nodes = Vec::new();
    collect_text_nodes(dom, dom.root, &mut nodes);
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

fn collect_text_nodes(dom: &Dom, id: NodeId, out: &mut Vec<NodeId>) {
    if dom.node_kind(id) == Some(NodeKind::Text) {
        out.push(id);
    }
    for child in dom.child_node_list(id).resolve(dom) {
        collect_text_nodes(dom, child, out);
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
}
