//! Spiral Browser — DOM Tree
//!
//! DOM tree representation for the Spiral Browser.

use spiral_core::{Error, Result};

/// Unique identifier for a DOM node.
pub type NodeId = usize;

/// DOM node types.
///
/// `Node` is the payload enum for element, text, comment and
/// document nodes. Document-fragment and document-type nodes are
/// also arena nodes in [`Dom`] (they have `NodeId`s, children where
/// the spec gives them children, and parent pointers), but their
/// payloads live in [`DocumentFragment`] and [`DocumentType`] and
/// are reached through `Dom::get_document_fragment` /
/// `Dom::get_document_type` rather than through `Dom::get_node`.
/// [`NodeKind`] names every kind uniformly for callers that need
/// to classify an arbitrary `NodeId`.
///
/// Keeping the two newer payloads outside `Node` is deliberate:
/// existing downstream matches on `Node` (layout, rendering) stay
/// exhaustive over the renderable kinds, and layout never walks
/// into a template's contents or a DOCTYPE because neither is
/// listed in an element's or the document's `children`. The
/// template contents fragment is linked from its host template
/// element instead (see [`Dom::template_content`]), and the
/// document type is linked from the [`Document`] node (see
/// [`Dom::doctype_id`]), matching the spec's host relationship
/// for template contents (WHATWG HTML §4.12.3).
#[derive(Debug, Clone)]
pub enum Node {
    Element(Element),
    Text(Text),
    Comment(Comment),
    Document(Document),
}

/// The kind of an arena node, covering every node `Dom` can hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeKind {
    /// An element node ([`Node::Element`]).
    Element,
    /// A text node ([`Node::Text`]).
    Text,
    /// A comment node ([`Node::Comment`]).
    Comment,
    /// The document root node ([`Node::Document`]).
    Document,
    /// A document fragment node ([`DocumentFragment`]), e.g. the
    /// contents of a `<template>` element.
    DocumentFragment,
    /// A document type node ([`DocumentType`]), e.g. the node for
    /// `<!DOCTYPE html>`.
    DocumentType,
}

/// Element node.
#[derive(Debug, Clone)]
pub struct Element {
    /// Tag name (e.g., "div", "span").
    pub tag: String,
    /// Attributes as key-value pairs.
    pub attributes: Vec<(String, String)>,
    /// Child node IDs.
    pub children: Vec<NodeId>,
    /// Parent node ID.
    pub parent: Option<NodeId>,
}

/// Text node.
#[derive(Debug, Clone)]
pub struct Text {
    /// Text content.
    pub content: String,
    /// Parent node ID.
    pub parent: Option<NodeId>,
}

/// Comment node.
#[derive(Debug, Clone)]
pub struct Comment {
    /// Comment text.
    pub content: String,
    /// Parent node ID.
    pub parent: Option<NodeId>,
}

/// Document root node.
#[derive(Debug, Clone)]
pub struct Document {
    /// Child node IDs. The DOCTYPE node is not listed here; it is
    /// linked through `doctype` instead, so tree walks over
    /// `children` (layout, painting) never encounter it.
    pub children: Vec<NodeId>,
    /// NodeId of the document's [`DocumentType`] node, if the
    /// parser saw a DOCTYPE.
    pub doctype: Option<NodeId>,
    /// Quirks mode.
    pub quirks_mode: bool,
}

/// Document fragment node.
///
/// A fragment has children but no parent: in the WHATWG DOM a
/// `DocumentFragment`'s parent is always null. A template
/// element's contents fragment (WHATWG HTML §4.12.3) instead
/// records its host template element in `host`; the fragment is
/// reached through [`Dom::template_content`] and is never listed
/// in the host element's `children`, so the contents are not
/// element children of the `<template>`.
#[derive(Debug, Clone)]
pub struct DocumentFragment {
    /// Child node IDs, in tree order.
    pub children: Vec<NodeId>,
    /// The element hosting this fragment (the `<template>` whose
    /// contents these are), or `None` for a free-standing
    /// fragment.
    pub host: Option<NodeId>,
}

/// Document type node (the node for a DOCTYPE declaration).
#[derive(Debug, Clone)]
pub struct DocumentType {
    /// The DOCTYPE name (e.g. `"html"`).
    pub name: String,
    /// The public identifier, or empty when absent.
    pub public_id: String,
    /// The system identifier, or empty when absent.
    pub system_id: String,
    /// Parent node ID (the document node, once linked).
    pub parent: Option<NodeId>,
}

/// Internal arena record. Element/text/comment/document payloads
/// keep the public [`Node`] representation; fragment and
/// document-type payloads are held alongside it so that every
/// node kind shares one `NodeId` space.
#[derive(Debug, Clone)]
enum NodeRecord {
    Node(Node),
    DocumentFragment(DocumentFragment),
    DocumentType(DocumentType),
}

/// DOM tree.
#[derive(Debug, Clone)]
pub struct Dom {
    /// All nodes in the tree.
    nodes: Vec<Option<NodeRecord>>,
    /// Root document node.
    pub root: NodeId,
}

impl Dom {
    /// Create a new empty DOM in quirks mode.
    ///
    /// The default is quirks mode because the HTML parser
    /// (§12.1) treats the absence of a DOCTYPE — by far the
    /// most common case on the modern web — as the quirks
    /// mode trigger. The parser flips this off when it sees a
    /// no-quirks DOCTYPE (e.g. `<!DOCTYPE html>`).
    pub fn new() -> Self {
        let doc = Document {
            children: Vec::new(),
            doctype: None,
            quirks_mode: true,
        };
        let nodes = vec![Some(NodeRecord::Node(Node::Document(doc)))];
        Self { nodes, root: 0 }
    }

    /// Create a new element node.
    pub fn create_element(&mut self, tag: &str) -> NodeId {
        let element = Element {
            tag: tag.to_string(),
            attributes: Vec::new(),
            children: Vec::new(),
            parent: None,
        };
        self.insert_node(Node::Element(element))
    }

    /// Create a new text node.
    pub fn create_text(&mut self, content: &str) -> NodeId {
        let text = Text {
            content: content.to_string(),
            parent: None,
        };
        self.insert_node(Node::Text(text))
    }

    /// Create a new comment node.
    pub fn create_comment(&mut self, content: &str) -> NodeId {
        let comment = Comment {
            content: content.to_string(),
            parent: None,
        };
        self.insert_node(Node::Comment(comment))
    }

    /// Create a new, free-standing document fragment node.
    pub fn create_document_fragment(&mut self) -> NodeId {
        self.insert_record(NodeRecord::DocumentFragment(DocumentFragment {
            children: Vec::new(),
            host: None,
        }))
    }

    /// Create the contents fragment for a `<template>` element.
    ///
    /// `host` is the template element's `NodeId`. The fragment is
    /// linked to its host (see [`Dom::template_content`]) but is
    /// not appended to the host's children: per WHATWG HTML
    /// §4.12.3 the template's contents are children of this
    /// fragment, not of the template element.
    pub fn create_document_fragment_with_host(&mut self, host: NodeId) -> NodeId {
        self.insert_record(NodeRecord::DocumentFragment(DocumentFragment {
            children: Vec::new(),
            host: Some(host),
        }))
    }

    /// Create a new document type node. Link it to the document
    /// with `append_child(dom.root, id)`; linking sets its parent
    /// to the document node and records it as the document's
    /// DOCTYPE (first one wins).
    pub fn create_document_type(&mut self, name: &str, public_id: &str, system_id: &str) -> NodeId {
        self.insert_record(NodeRecord::DocumentType(DocumentType {
            name: name.to_string(),
            public_id: public_id.to_string(),
            system_id: system_id.to_string(),
            parent: None,
        }))
    }

    /// The contents fragment of a `<template>` element: the
    /// document fragment whose host is `template_id`, if one has
    /// been created for it.
    #[must_use]
    pub fn template_content(&self, template_id: NodeId) -> Option<NodeId> {
        self.nodes.iter().position(|record| {
            matches!(
                record,
                Some(NodeRecord::DocumentFragment(f)) if f.host == Some(template_id)
            )
        })
    }

    /// The document's DOCTYPE node, if the parser saw one.
    #[must_use]
    pub fn doctype_id(&self) -> Option<NodeId> {
        match self.get_node(self.root) {
            Some(Node::Document(doc)) => doc.doctype,
            _ => None,
        }
    }

    /// The kind of the node at `id`, or `None` for an unknown id.
    #[must_use]
    pub fn node_kind(&self, id: NodeId) -> Option<NodeKind> {
        match self.nodes.get(id).and_then(|n| n.as_ref())? {
            NodeRecord::Node(Node::Element(_)) => Some(NodeKind::Element),
            NodeRecord::Node(Node::Text(_)) => Some(NodeKind::Text),
            NodeRecord::Node(Node::Comment(_)) => Some(NodeKind::Comment),
            NodeRecord::Node(Node::Document(_)) => Some(NodeKind::Document),
            NodeRecord::DocumentFragment(_) => Some(NodeKind::DocumentFragment),
            NodeRecord::DocumentType(_) => Some(NodeKind::DocumentType),
        }
    }

    /// Get a document fragment node by ID.
    pub fn get_document_fragment(&self, id: NodeId) -> Option<&DocumentFragment> {
        match self.nodes.get(id).and_then(|n| n.as_ref())? {
            NodeRecord::DocumentFragment(f) => Some(f),
            _ => None,
        }
    }

    /// Get a document type node by ID.
    pub fn get_document_type(&self, id: NodeId) -> Option<&DocumentType> {
        match self.nodes.get(id).and_then(|n| n.as_ref())? {
            NodeRecord::DocumentType(d) => Some(d),
            _ => None,
        }
    }

    /// Append a child node to a parent.
    ///
    /// Parents may be elements, the document, or document
    /// fragments. Appending a document fragment moves its
    /// children into the parent (the fragment itself is not
    /// inserted), per DOM `appendChild` semantics. Appending a
    /// document type is only valid on the document node: it sets
    /// the DOCTYPE link instead of entering the document's
    /// `children`.
    pub fn append_child(&mut self, parent: NodeId, child: NodeId) -> Result<()> {
        if parent >= self.nodes.len() || child >= self.nodes.len() {
            return Err(Error::Dom("Invalid node ID".to_string()));
        }
        if matches!(self.nodes[child], Some(NodeRecord::DocumentFragment(_))) {
            self.require_child_bearing(parent)?;
            let children = match &mut self.nodes[child] {
                Some(NodeRecord::DocumentFragment(f)) => std::mem::take(&mut f.children),
                _ => unreachable!(),
            };
            for grandchild in children {
                self.append_child(parent, grandchild)?;
            }
            return Ok(());
        }
        if matches!(self.nodes[child], Some(NodeRecord::DocumentType(_))) {
            match &mut self.nodes[parent] {
                Some(NodeRecord::Node(Node::Document(doc))) => {
                    if doc.doctype.is_none() {
                        doc.doctype = Some(child);
                    }
                }
                _ => {
                    return Err(Error::Dom(
                        "DocumentType parent must be a Document".to_string(),
                    ));
                }
            }
            if let Some(NodeRecord::DocumentType(dt)) = &mut self.nodes[child] {
                dt.parent = Some(parent);
            }
            return Ok(());
        }
        match &mut self.nodes[parent] {
            Some(NodeRecord::Node(Node::Element(el))) => {
                el.children.push(child);
            }
            Some(NodeRecord::Node(Node::Document(doc))) => {
                doc.children.push(child);
            }
            Some(NodeRecord::DocumentFragment(f)) => {
                f.children.push(child);
            }
            _ => {
                return Err(Error::Dom("Parent cannot have children".to_string()));
            }
        }
        self.set_parent_pointer(child, Some(parent));
        Ok(())
    }

    /// Check that `parent` can hold children (element, document,
    /// or document fragment).
    fn require_child_bearing(&self, parent: NodeId) -> Result<()> {
        match &self.nodes[parent] {
            Some(NodeRecord::Node(Node::Element(_)))
            | Some(NodeRecord::Node(Node::Document(_)))
            | Some(NodeRecord::DocumentFragment(_)) => Ok(()),
            _ => Err(Error::Dom("Parent cannot have children".to_string())),
        }
    }

    /// Set the parent pointer of an element, text, comment, or
    /// document-type node. Document fragments and the document
    /// itself have no parent pointer to set.
    fn set_parent_pointer(&mut self, child: NodeId, parent: Option<NodeId>) {
        if let Some(record) = &mut self.nodes[child] {
            match record {
                NodeRecord::Node(Node::Element(el)) => el.parent = parent,
                NodeRecord::Node(Node::Text(t)) => t.parent = parent,
                NodeRecord::Node(Node::Comment(c)) => c.parent = parent,
                NodeRecord::Node(Node::Document(_)) => {}
                NodeRecord::DocumentFragment(_) => {}
                NodeRecord::DocumentType(dt) => dt.parent = parent,
            }
        }
    }

    /// Insert a child node at a specific position in the parent's
    /// child list. Used by the HTML parser's foster-parenting
    /// algorithm (WHATWG §12.2.6.1) to splice an orphan BEFORE
    /// an existing table sibling. `pos` is clamped to the parent's
    /// current child count.
    pub fn insert_child(&mut self, parent: NodeId, pos: usize, child: NodeId) -> Result<()> {
        if parent >= self.nodes.len() || child >= self.nodes.len() {
            return Err(Error::Dom("Invalid node ID".to_string()));
        }
        if matches!(self.nodes[child], Some(NodeRecord::DocumentFragment(_))) {
            self.require_child_bearing(parent)?;
            let start = pos.min(self.child_count(parent));
            let children = match &mut self.nodes[child] {
                Some(NodeRecord::DocumentFragment(f)) => std::mem::take(&mut f.children),
                _ => unreachable!(),
            };
            for (offset, grandchild) in children.into_iter().enumerate() {
                let at = if offset == 0 {
                    start
                } else {
                    // Each inserted grandchild shifts the next
                    // insertion point one slot further right.
                    start + offset
                };
                self.insert_child(parent, at, grandchild)?;
            }
            return Ok(());
        }
        if matches!(self.nodes[child], Some(NodeRecord::DocumentType(_))) {
            // The DOCTYPE link has no position: delegate to the
            // append path, which validates the parent and links
            // the node without entering `children`.
            return self.append_child(parent, child);
        }
        let pos = pos.min(self.child_count(parent));
        match &mut self.nodes[parent] {
            Some(NodeRecord::Node(Node::Element(el))) => {
                el.children.insert(pos, child);
            }
            Some(NodeRecord::Node(Node::Document(doc))) => {
                doc.children.insert(pos, child);
            }
            Some(NodeRecord::DocumentFragment(f)) => {
                f.children.insert(pos, child);
            }
            _ => return Err(Error::Dom("Parent cannot have children".to_string())),
        }
        self.set_parent_pointer(child, Some(parent));
        Ok(())
    }

    /// Number of children currently listed for `parent` (0 for
    /// childless kinds).
    fn child_count(&self, parent: NodeId) -> usize {
        match &self.nodes[parent] {
            Some(NodeRecord::Node(Node::Element(el))) => el.children.len(),
            Some(NodeRecord::Node(Node::Document(doc))) => doc.children.len(),
            Some(NodeRecord::DocumentFragment(f)) => f.children.len(),
            _ => 0,
        }
    }

    /// Get a node by ID.
    ///
    /// Returns the [`Node`] payload for element, text, comment,
    /// and document nodes. Document-fragment and document-type
    /// nodes return `None` here: read them through
    /// [`Dom::get_document_fragment`] and
    /// [`Dom::get_document_type`], or classify any id with
    /// [`Dom::node_kind`].
    pub fn get_node(&self, id: NodeId) -> Option<&Node> {
        match self.nodes.get(id).and_then(|n| n.as_ref())? {
            NodeRecord::Node(node) => Some(node),
            _ => None,
        }
    }

    /// Get a mutable reference to a node by ID. Like
    /// [`Dom::get_node`], fragment and document-type ids return
    /// `None`.
    pub fn get_node_mut(&mut self, id: NodeId) -> Option<&mut Node> {
        match self.nodes.get_mut(id).and_then(|n| n.as_mut())? {
            NodeRecord::Node(node) => Some(node),
            _ => None,
        }
    }

    /// Set the document's quirks mode.
    ///
    /// Quirks mode affects CSS rendering, not the DOM shape.
    /// Set by the HTML parser from the DOCTYPE token.
    pub fn set_quirks_mode(&mut self, quirks: bool) {
        if let Some(Node::Document(doc)) = self.get_node_mut(self.root) {
            doc.quirks_mode = quirks;
        }
    }

    /// Get the document's quirks mode.
    ///
    /// Returns `true` when the document is in quirks mode (the
    /// default before the parser has seen a non-quirks DOCTYPE).
    /// WHATWG HTML §12.1 defines quirks mode; the parser sets
    /// this to `false` when it sees a no-quirks or limited-quirks
    /// DOCTYPE (e.g. `<!DOCTYPE html>`).
    pub fn quirks_mode(&self) -> bool {
        match self.get_node(self.root) {
            Some(Node::Document(doc)) => doc.quirks_mode,
            _ => true,
        }
    }

    /// Get element tag name.
    pub fn get_tag(&self, id: NodeId) -> Option<&str> {
        match self.get_node(id)? {
            Node::Element(el) => Some(&el.tag),
            _ => None,
        }
    }

    /// Get element attributes.
    pub fn get_attributes(&self, id: NodeId) -> Option<&[(String, String)]> {
        match self.get_node(id)? {
            Node::Element(el) => Some(&el.attributes),
            _ => None,
        }
    }

    /// Get a reference to a text node, if the node is a text node.
    pub fn get_text(&self, id: NodeId) -> Option<&Text> {
        match self.get_node(id)? {
            Node::Text(t) => Some(t),
            _ => None,
        }
    }

    /// Get a mutable reference to a text node, if the node is a text node.
    pub fn get_text_mut(&mut self, id: NodeId) -> Option<&mut Text> {
        match self.nodes.get_mut(id).and_then(|n| n.as_mut()) {
            Some(NodeRecord::Node(Node::Text(t))) => Some(t),
            _ => None,
        }
    }

    /// Get children of a node. Document fragments return their
    /// contents; the document returns its `children` (the DOCTYPE
    /// node is linked separately, see [`Dom::doctype_id`]), and a
    /// template element returns its own children — never its
    /// contents fragment's children.
    pub fn get_children(&self, id: NodeId) -> Option<Vec<NodeId>> {
        match self.nodes.get(id).and_then(|n| n.as_ref())? {
            NodeRecord::Node(Node::Element(el)) => Some(el.children.clone()),
            NodeRecord::Node(Node::Document(doc)) => Some(doc.children.clone()),
            NodeRecord::DocumentFragment(f) => Some(f.children.clone()),
            _ => None,
        }
    }

    /// Get parent of a node. Document fragments have no parent
    /// (their `host`, if any, is not a parent); the document and
    /// unknown ids also return `None`.
    pub fn get_parent(&self, id: NodeId) -> Option<NodeId> {
        match self.nodes.get(id).and_then(|n| n.as_ref())? {
            NodeRecord::Node(Node::Element(el)) => el.parent,
            NodeRecord::Node(Node::Text(t)) => t.parent,
            NodeRecord::Node(Node::Comment(c)) => c.parent,
            NodeRecord::DocumentType(dt) => dt.parent,
            _ => None,
        }
    }

    /// Insert a node into the tree.
    fn insert_node(&mut self, node: Node) -> NodeId {
        self.insert_record(NodeRecord::Node(node))
    }

    /// Insert an arena record and return its id. Ids are dense
    /// and never reused.
    fn insert_record(&mut self, record: NodeRecord) -> NodeId {
        let id = self.nodes.len();
        self.nodes.push(Some(record));
        id
    }

    /// Set or overwrite an attribute on an element node.
    pub fn set_attribute(&mut self, id: NodeId, name: &str, value: &str) -> Result<()> {
        match self.nodes.get_mut(id).and_then(|n| n.as_mut()) {
            Some(NodeRecord::Node(Node::Element(el))) => {
                if let Some(attr) = el.attributes.iter_mut().find(|(k, _)| k == name) {
                    attr.1 = value.to_string();
                } else {
                    el.attributes.push((name.to_string(), value.to_string()));
                }
                Ok(())
            }
            _ => Err(Error::Dom("Node is not an element".to_string())),
        }
    }

    /// Remove a child from its parent and return it.
    ///
    /// Removing a fragment's child clears that child's parent.
    /// Removing the document type from the document clears the
    /// document's DOCTYPE link.
    pub fn remove_child(&mut self, parent: NodeId, child: NodeId) -> Result<()> {
        if parent >= self.nodes.len() || child >= self.nodes.len() {
            return Err(Error::Dom("Invalid node ID".to_string()));
        }
        let child_is_doctype = matches!(self.nodes[child], Some(NodeRecord::DocumentType(_)));
        let removed = match &mut self.nodes[parent] {
            Some(NodeRecord::Node(Node::Element(el))) => {
                let pos = el
                    .children
                    .iter()
                    .position(|&c| c == child)
                    .ok_or_else(|| Error::Dom("Child not found in parent".to_string()))?;
                el.children.remove(pos)
            }
            Some(NodeRecord::Node(Node::Document(doc))) => {
                if doc.doctype == Some(child) && child_is_doctype {
                    doc.doctype = None;
                    child
                } else {
                    let pos = doc
                        .children
                        .iter()
                        .position(|&c| c == child)
                        .ok_or_else(|| Error::Dom("Child not found in parent".to_string()))?;
                    doc.children.remove(pos)
                }
            }
            Some(NodeRecord::DocumentFragment(f)) => {
                let pos = f
                    .children
                    .iter()
                    .position(|&c| c == child)
                    .ok_or_else(|| Error::Dom("Child not found in parent".to_string()))?;
                f.children.remove(pos)
            }
            _ => return Err(Error::Dom("Parent cannot have children".to_string())),
        };
        debug_assert_eq!(removed, child);
        self.set_parent_pointer(child, None);
        Ok(())
    }

    /// Returns an iterator over all descendants of `id` in document order.
    #[must_use]
    pub fn descendants(&self, id: NodeId) -> Descendants<'_> {
        Descendants {
            dom: self,
            stack: vec![(id, 0)],
        }
    }

    /// Returns an iterator over the ancestors of `id`, starting with `id`
    /// itself.
    #[must_use]
    pub fn ancestors(&self, id: NodeId) -> Ancestors<'_> {
        Ancestors {
            dom: self,
            current: Some(id),
        }
    }

    /// Returns the total number of nodes (including `None` tombstones).
    #[must_use]
    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }
}

/// A `(NodeId, depth)` pair used by the tree-walker iterators.
pub type NodeDepth = (NodeId, usize);

/// Depth-first pre-order iterator over all descendants of a node.
pub struct Descendants<'a> {
    dom: &'a Dom,
    stack: Vec<NodeDepth>,
}

impl<'a> Iterator for Descendants<'a> {
    type Item = NodeDepth;
    fn next(&mut self) -> Option<Self::Item> {
        let (id, depth) = self.stack.pop()?;
        if let Some(children) = self.dom.get_children(id) {
            for child in children.into_iter().rev() {
                self.stack.push((child, depth + 1));
            }
        }
        Some((id, depth))
    }
}

/// Iterator over the ancestors of a node (starting with the node itself).
pub struct Ancestors<'a> {
    dom: &'a Dom,
    current: Option<NodeId>,
}

impl<'a> Iterator for Ancestors<'a> {
    type Item = NodeId;
    fn next(&mut self) -> Option<Self::Item> {
        let id = self.current?;
        self.current = self.dom.get_parent(id);
        Some(id)
    }
}

impl Default for Dom {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_create_dom() {
        let dom = Dom::new();
        assert_eq!(dom.root, 0);
        assert!(dom.get_node(0).is_some());
    }

    #[test]
    fn test_create_element() {
        let mut dom = Dom::new();
        let div = dom.create_element("div");
        assert_eq!(dom.get_tag(div), Some("div"));
    }

    #[test]
    fn test_append_child() {
        let mut dom = Dom::new();
        let div = dom.create_element("div");
        let text = dom.create_text("Hello");
        dom.append_child(div, text).unwrap();
        let children = dom.get_children(div).unwrap();
        assert_eq!(children.len(), 1);
        assert_eq!(children[0], text);
    }

    #[test]
    fn test_parent_relationship() {
        let mut dom = Dom::new();
        let div = dom.create_element("div");
        let span = dom.create_element("span");
        dom.append_child(div, span).unwrap();
        assert_eq!(dom.get_parent(span), Some(div));
    }

    #[test]
    fn test_set_attribute() {
        let mut dom = Dom::new();
        let div = dom.create_element("div");
        dom.set_attribute(div, "id", "main").unwrap();
        dom.set_attribute(div, "class", "container").unwrap();
        let attrs = dom.get_attributes(div).unwrap();
        assert_eq!(attrs.len(), 2);
        assert_eq!(attrs[0], ("id".to_string(), "main".to_string()));
        assert_eq!(attrs[1], ("class".to_string(), "container".to_string()));
    }

    #[test]
    fn test_set_attribute_overwrite() {
        let mut dom = Dom::new();
        let div = dom.create_element("div");
        dom.set_attribute(div, "id", "old").unwrap();
        dom.set_attribute(div, "id", "new").unwrap();
        let attrs = dom.get_attributes(div).unwrap();
        assert_eq!(attrs.len(), 1);
        assert_eq!(attrs[0].1, "new");
    }

    #[test]
    fn test_set_attribute_non_element_errors() {
        let mut dom = Dom::new();
        let text = dom.create_text("hello");
        assert!(dom.set_attribute(text, "id", "bad").is_err());
    }

    #[test]
    fn test_remove_child() {
        let mut dom = Dom::new();
        let div = dom.create_element("div");
        let span = dom.create_element("span");
        dom.append_child(div, span).unwrap();
        assert_eq!(dom.get_children(div).unwrap().len(), 1);
        dom.remove_child(div, span).unwrap();
        assert_eq!(dom.get_children(div).unwrap().len(), 0);
        assert_eq!(dom.get_parent(span), None);
    }

    #[test]
    fn test_remove_child_not_found_errors() {
        let mut dom = Dom::new();
        let div = dom.create_element("div");
        let span = dom.create_element("span");
        assert!(dom.remove_child(div, span).is_err());
    }

    #[test]
    fn test_descendants_iterator() {
        let mut dom = Dom::new();
        let root = dom.root;
        let div = dom.create_element("div");
        let span = dom.create_element("span");
        let text = dom.create_text("hello");
        dom.append_child(root, div).unwrap();
        dom.append_child(div, span).unwrap();
        dom.append_child(span, text).unwrap();
        let nodes: Vec<NodeId> = dom.descendants(root).map(|(id, _)| id).collect();
        assert_eq!(nodes, vec![root, div, span, text]);
    }

    #[test]
    fn test_descendants_depths() {
        let mut dom = Dom::new();
        let root = dom.root;
        let div = dom.create_element("div");
        let span = dom.create_element("span");
        dom.append_child(root, div).unwrap();
        dom.append_child(div, span).unwrap();
        let depths: Vec<usize> = dom.descendants(root).map(|(_, d)| d).collect();
        assert_eq!(depths, vec![0, 1, 2]);
    }

    #[test]
    fn test_ancestors_iterator() {
        let mut dom = Dom::new();
        let root = dom.root;
        let div = dom.create_element("div");
        let span = dom.create_element("span");
        dom.append_child(root, div).unwrap();
        dom.append_child(div, span).unwrap();
        let ancestors: Vec<NodeId> = dom.ancestors(span).collect();
        assert_eq!(ancestors, vec![span, div, root]);
    }

    #[test]
    fn test_node_count() {
        let mut dom = Dom::new();
        assert_eq!(dom.node_count(), 1); // document root
        let div = dom.create_element("div");
        dom.append_child(dom.root, div).unwrap();
        assert_eq!(dom.node_count(), 2);
    }

    #[test]
    fn test_create_document_fragment_and_children() {
        let mut dom = Dom::new();
        let frag = dom.create_document_fragment();
        assert_eq!(dom.node_kind(frag), Some(NodeKind::DocumentFragment));
        assert!(dom.get_node(frag).is_none());
        let frag_ref = dom.get_document_fragment(frag).expect("fragment payload");
        assert_eq!(frag_ref.host, None);
        assert!(frag_ref.children.is_empty());
        let span = dom.create_element("span");
        dom.append_child(frag, span).unwrap();
        assert_eq!(dom.get_children(frag), Some(vec![span]));
        assert_eq!(dom.get_parent(span), Some(frag));
        // A fragment's own parent is always null (WHATWG DOM).
        assert_eq!(dom.get_parent(frag), None);
    }

    #[test]
    fn test_template_content_owner_link() {
        let mut dom = Dom::new();
        let template = dom.create_element("template");
        dom.append_child(dom.root, template).unwrap();
        assert_eq!(dom.template_content(template), None);
        let frag = dom.create_document_fragment_with_host(template);
        assert_eq!(dom.template_content(template), Some(frag));
        let frag_ref = dom.get_document_fragment(frag).expect("fragment payload");
        assert_eq!(frag_ref.host, Some(template));
        // The fragment is the host link, not a child of the element.
        assert_eq!(dom.get_children(template), Some(vec![]));
        let div = dom.create_element("div");
        dom.append_child(frag, div).unwrap();
        assert_eq!(dom.get_children(frag), Some(vec![div]));
        assert_eq!(dom.get_parent(div), Some(frag));
        assert_eq!(dom.get_children(template), Some(vec![]));
        // Walking the template element does not descend into content.
        let descended: Vec<NodeId> = dom.descendants(template).map(|(id, _)| id).collect();
        assert_eq!(descended, vec![template]);
        let from_frag: Vec<NodeId> = dom.descendants(frag).map(|(id, _)| id).collect();
        assert_eq!(from_frag, vec![frag, div]);
    }

    #[test]
    fn test_append_fragment_moves_children() {
        let mut dom = Dom::new();
        let div = dom.create_element("div");
        let frag = dom.create_document_fragment();
        let a = dom.create_element("a");
        let b = dom.create_text("b");
        dom.append_child(frag, a).unwrap();
        dom.append_child(frag, b).unwrap();
        dom.append_child(div, frag).unwrap();
        assert_eq!(dom.get_children(div), Some(vec![a, b]));
        assert_eq!(dom.get_children(frag), Some(vec![]));
        assert_eq!(dom.get_parent(a), Some(div));
        assert_eq!(dom.get_parent(b), Some(div));
    }

    #[test]
    fn test_insert_into_fragment_and_remove_child() {
        let mut dom = Dom::new();
        let frag = dom.create_document_fragment();
        let a = dom.create_element("a");
        let b = dom.create_element("b");
        dom.append_child(frag, a).unwrap();
        dom.insert_child(frag, 0, b).unwrap();
        assert_eq!(dom.get_children(frag), Some(vec![b, a]));
        dom.remove_child(frag, b).unwrap();
        assert_eq!(dom.get_children(frag), Some(vec![a]));
        assert_eq!(dom.get_parent(b), None);
    }

    #[test]
    fn test_create_document_type_and_link() {
        let mut dom = Dom::new();
        assert_eq!(dom.doctype_id(), None);
        let dt = dom.create_document_type("html", "-//W3C//DTD HTML 4.01//EN", "sys.dtd");
        assert_eq!(dom.node_kind(dt), Some(NodeKind::DocumentType));
        assert!(dom.get_node(dt).is_none());
        dom.append_child(dom.root, dt).unwrap();
        assert_eq!(dom.doctype_id(), Some(dt));
        let dt_ref = dom.get_document_type(dt).expect("doctype payload");
        assert_eq!(dt_ref.name, "html");
        assert_eq!(dt_ref.public_id, "-//W3C//DTD HTML 4.01//EN");
        assert_eq!(dt_ref.system_id, "sys.dtd");
        assert_eq!(dom.get_parent(dt), Some(dom.root));
        // The DOCTYPE is linked, not listed among document children.
        assert_eq!(dom.get_children(dom.root), Some(vec![]));
        // A second DOCTYPE does not replace the first link.
        let dt2 = dom.create_document_type("svg", "", "");
        dom.append_child(dom.root, dt2).unwrap();
        assert_eq!(dom.doctype_id(), Some(dt));
        // Removing the linked DOCTYPE clears the link.
        dom.remove_child(dom.root, dt).unwrap();
        assert_eq!(dom.doctype_id(), None);
        assert_eq!(dom.get_parent(dt), None);
    }

    #[test]
    fn test_document_type_append_to_element_errors() {
        let mut dom = Dom::new();
        let div = dom.create_element("div");
        let dt = dom.create_document_type("html", "", "");
        assert!(dom.append_child(div, dt).is_err());
    }

    #[test]
    fn test_node_kind_for_existing_kinds() {
        let mut dom = Dom::new();
        assert_eq!(dom.node_kind(dom.root), Some(NodeKind::Document));
        let div = dom.create_element("div");
        let text = dom.create_text("hi");
        let comment = dom.create_comment("note");
        assert_eq!(dom.node_kind(div), Some(NodeKind::Element));
        assert_eq!(dom.node_kind(text), Some(NodeKind::Text));
        assert_eq!(dom.node_kind(comment), Some(NodeKind::Comment));
        assert_eq!(dom.node_kind(9999), None);
    }
}
