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

/// The namespace of an element node (WHATWG DOM namespace
/// administration for parsed foreign content). HTML elements
/// parsed from HTML content are [`Namespace::Html`]; `<svg>`
/// subtrees are [`Namespace::Svg`] and `<math>` subtrees are
/// [`Namespace::Mathml`], as the HTML parser's foreign-content
/// rules require (WHATWG HTML §13.2.6.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Namespace {
    /// The HTML namespace (`http://www.w3.org/1999/xhtml`).
    #[default]
    Html,
    /// The SVG namespace (`http://www.w3.org/2000/svg`).
    Svg,
    /// The MathML namespace (`http://www.w3.org/1998/Math/MathML`).
    Mathml,
}

impl Namespace {
    /// The namespace URI for this namespace.
    #[must_use]
    pub fn uri(self) -> &'static str {
        match self {
            Namespace::Html => "http://www.w3.org/1999/xhtml",
            Namespace::Svg => "http://www.w3.org/2000/svg",
            Namespace::Mathml => "http://www.w3.org/1998/Math/MathML",
        }
    }

    /// Whether this is the HTML namespace.
    #[must_use]
    pub fn is_html(self) -> bool {
        matches!(self, Namespace::Html)
    }
}

/// Element node.
#[derive(Debug, Clone)]
pub struct Element {
    /// Tag name (e.g., "div", "span"). For foreign content this
    /// is the adjusted tag name (e.g. SVG `foreignObject`, not
    /// the tokeniser's lower-cased spelling).
    pub tag: String,
    /// The element's namespace ([`Namespace::Html`] unless the
    /// parser placed it in SVG or MathML foreign content).
    pub namespace: Namespace,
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

/// One named attribute: the `Attr` node of WHATWG DOM §4.2.
/// In this arena attributes are stored inline on the element;
/// `Attr` is the owned snapshot handed out by the
/// [`NamedNodeMap`] surface and accepted by
/// [`Dom::set_named_item`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attr {
    /// Attribute name (exactly as stored on the element).
    pub name: String,
    /// Attribute value.
    pub value: String,
}

/// Live-or-static list of child nodes (WHATWG DOM `NodeList`).
///
/// A *static* list freezes its [`NodeId`]s at creation (the
/// result of a query such as `querySelectorAll`). A *live* list
/// re-reads the parent's children from the [`Dom`] on every
/// resolution, so tree mutations are visible without rebuilding
/// the list (the result of `childNodes`). Resolution takes the
/// `Dom` explicitly because this arena has no borrowed views.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NodeList {
    /// Frozen snapshot of node ids, in tree order.
    Static(Vec<NodeId>),
    /// Live view: children of this node, re-read per resolution.
    LiveChildren(NodeId),
}

impl NodeList {
    /// Number of nodes this list currently resolves to.
    #[must_use]
    pub fn len(&self, dom: &Dom) -> usize {
        self.resolve(dom).len()
    }

    /// Whether this list currently resolves to nothing.
    #[must_use]
    pub fn is_empty(&self, dom: &Dom) -> bool {
        self.len(dom) == 0
    }

    /// The `index`-th node (0-based), if any.
    #[must_use]
    pub fn item(&self, dom: &Dom, index: usize) -> Option<NodeId> {
        self.resolve(dom).into_iter().nth(index)
    }

    /// Resolve to the current node ids, in tree order. Live
    /// lists re-read the tree; static lists return their frozen
    /// snapshot. A live parent that no longer resolves yields
    /// an empty list.
    #[must_use]
    pub fn resolve(&self, dom: &Dom) -> Vec<NodeId> {
        match self {
            NodeList::Static(nodes) => nodes.clone(),
            NodeList::LiveChildren(parent) => dom.get_children(*parent).unwrap_or_default(),
        }
    }
}

/// Live-or-static collection of element children (WHATWG DOM
/// `HTMLCollection`). Like [`NodeList`], but only element nodes
/// resolve, and lookup by `id` attribute is supported.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HTMLCollection {
    /// Frozen snapshot of element ids, in tree order.
    Static(Vec<NodeId>),
    /// Live view: element children of this node.
    LiveElementChildren(NodeId),
}

impl HTMLCollection {
    /// Number of elements this collection currently resolves to.
    #[must_use]
    pub fn len(&self, dom: &Dom) -> usize {
        self.resolve(dom).len()
    }

    /// Whether this collection currently resolves to nothing.
    #[must_use]
    pub fn is_empty(&self, dom: &Dom) -> bool {
        self.len(dom) == 0
    }

    /// The `index`-th element (0-based), if any.
    #[must_use]
    pub fn item(&self, dom: &Dom, index: usize) -> Option<NodeId> {
        self.resolve(dom).into_iter().nth(index)
    }

    /// The first resolved element whose `id` attribute equals
    /// `name` (`HTMLCollection.namedItem`).
    #[must_use]
    pub fn named_item(&self, dom: &Dom, name: &str) -> Option<NodeId> {
        self.resolve(dom)
            .into_iter()
            .find(|&id| dom.get_attribute(id, "id") == Some(name))
    }

    /// Resolve to the current element ids, in tree order.
    #[must_use]
    pub fn resolve(&self, dom: &Dom) -> Vec<NodeId> {
        let ids = match self {
            HTMLCollection::Static(nodes) => nodes.clone(),
            HTMLCollection::LiveElementChildren(parent) => {
                dom.get_children(*parent).unwrap_or_default()
            }
        };
        ids.into_iter()
            .filter(|&id| dom.node_kind(id) == Some(NodeKind::Element))
            .collect()
    }
}

/// Snapshot of an element's attributes (WHATWG DOM
/// `NamedNodeMap`). Attribute order is document order (the order
/// the parser stored them in). The map is a snapshot: mutate the
/// element through [`Dom::set_named_item`] /
/// [`Dom::remove_named_item`] and rebuild the map to re-read.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NamedNodeMap {
    attrs: Vec<Attr>,
}

impl NamedNodeMap {
    /// Number of attributes in the map.
    #[must_use]
    pub fn len(&self) -> usize {
        self.attrs.len()
    }

    /// Whether the map is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.attrs.is_empty()
    }

    /// The `index`-th attribute (0-based), if any.
    #[must_use]
    pub fn item(&self, index: usize) -> Option<&Attr> {
        self.attrs.get(index)
    }

    /// The attribute named `name`, if present.
    #[must_use]
    pub fn get_named_item(&self, name: &str) -> Option<&Attr> {
        self.attrs.iter().find(|a| a.name == name)
    }

    /// All attributes in document order.
    #[must_use]
    pub fn attrs(&self) -> &[Attr] {
        &self.attrs
    }
}

/// A token-list view over one attribute of one element (WHATWG
/// DOM `DOMTokenList`, e.g. `classList` over the `class`
/// attribute). The view holds no state of its own: every
/// operation re-reads and rewrites the backing attribute, so
/// `class` attribute changes and token-list mutations stay in
/// sync by construction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DomTokenList {
    /// Element whose attribute backs this list.
    pub element: NodeId,
    /// Backing attribute name (stored exactly; callers pass the
    /// lower-case HTML spelling).
    pub attribute: String,
}

/// Convert a `dataset` property name to its `data-*` attribute
/// name (WHATWG HTML "DOMStringMap" conversion): each uppercase
/// ASCII letter becomes `-` plus its lowercase form. Returns
/// `None` for names that have no valid attribute form: the empty
/// name, and names containing `-` followed by a lowercase ASCII
/// letter (setting those through `dataset` throws a
/// `SyntaxError` in the spec, because the round trip would be
/// lossy).
#[must_use]
pub fn dataset_attribute_name(property: &str) -> Option<String> {
    if property.is_empty() {
        return None;
    }
    let bytes = property.as_bytes();
    if bytes
        .windows(2)
        .any(|w| w[0] == b'-' && w[1].is_ascii_lowercase())
    {
        return None;
    }
    let mut out = String::from("data-");
    for ch in property.chars() {
        if ch.is_ascii_uppercase() {
            out.push('-');
            out.push(ch.to_ascii_lowercase());
        } else {
            out.push(ch);
        }
    }
    Some(out)
}

/// Convert a `data-*` attribute name to its `dataset` property
/// name: strip the `data-` prefix, then drop each `-` that is
/// followed by a lowercase ASCII letter and uppercase that
/// letter. Returns `None` when `attribute` is not a `data-*`
/// name, or the remainder is empty or begins with `-` (the spec
/// excludes those from the supported property names).
#[must_use]
pub fn dataset_property_name(attribute: &str) -> Option<String> {
    let rest = attribute.strip_prefix("data-")?;
    if rest.is_empty() || rest.starts_with('-') {
        return None;
    }
    let mut out = String::with_capacity(rest.len());
    let mut chars = rest.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '-' {
            match chars.peek() {
                Some(&next) if next.is_ascii_lowercase() => {
                    out.push(chars.next().unwrap().to_ascii_uppercase());
                }
                _ => out.push('-'),
            }
        } else {
            out.push(ch);
        }
    }
    Some(out)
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
    /// `<script>` elements parsed via fragment insertion (`innerHTML`)
    /// that must remain inert even if moved or cloned into the document.
    inert_scripts: std::collections::HashSet<NodeId>,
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
        Self {
            nodes,
            root: 0,
            inert_scripts: std::collections::HashSet::new(),
        }
    }

    /// Mark a `<script>` element as inert (e.g. created by HTML fragment
    /// parsing such as `innerHTML`).
    pub fn mark_script_inert(&mut self, id: NodeId) {
        self.inert_scripts.insert(id);
    }

    /// Whether `id` was marked inert at creation (or cloned from an inert
    /// `<script>`).
    #[must_use]
    pub fn is_script_inert(&self, id: NodeId) -> bool {
        self.inert_scripts.contains(&id)
    }

    /// Create a new element node in the HTML namespace.
    pub fn create_element(&mut self, tag: &str) -> NodeId {
        self.create_element_ns(tag, Namespace::Html)
    }

    /// Create a new element node in `namespace` (WHATWG DOM
    /// `createElementNS`). The HTML parser uses this for SVG and
    /// MathML foreign content; ordinary markup keeps using
    /// [`Dom::create_element`].
    pub fn create_element_ns(&mut self, tag: &str, namespace: Namespace) -> NodeId {
        let element = Element {
            tag: tag.to_string(),
            namespace,
            attributes: Vec::new(),
            children: Vec::new(),
            parent: None,
        };
        self.insert_node(Node::Element(element))
    }

    /// The namespace of element `id`, or `None` when `id` is not
    /// an element.
    #[must_use]
    pub fn get_namespace(&self, id: NodeId) -> Option<Namespace> {
        match self.get_node(id)? {
            Node::Element(el) => Some(el.namespace),
            _ => None,
        }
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
        // Review round 2: the document node itself can never
        // be a child — inserting it would build a cyclic tree
        // (its parent pointer cannot be set to break the loop).
        if matches!(self.nodes[child], Some(NodeRecord::Node(Node::Document(_)))) {
            return Err(Error::Dom(
                "Document node cannot be inserted as a child".to_string(),
            ));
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

    /// Value of attribute `name` on element `id`, if present.
    ///
    /// Spec: WHATWG DOM §4.3. Attribute names are
    /// matched exactly as stored; the HTML parser lower-cases
    /// attribute names, and `set_attribute` keeps the caller's
    /// spelling. Callers wanting HTML semantics pass lower-case
    /// names (see `dataset_attribute_name` for the `data-*` half).
    #[must_use]
    pub fn get_attribute(&self, id: NodeId, name: &str) -> Option<&str> {
        self.get_attributes(id)?
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }

    /// Whether element `id` has attribute `name`.
    #[must_use]
    pub fn has_attribute(&self, id: NodeId, name: &str) -> bool {
        self.get_attribute(id, name).is_some()
    }

    /// Remove attribute `name` from element `id`, returning its old
    /// value. `None` when the attribute was absent or `id` is not an
    /// element. Spec: WHATWG DOM `removeAttribute` §4.3.
    pub fn remove_attribute(&mut self, id: NodeId, name: &str) -> Option<String> {
        let Some(NodeRecord::Node(Node::Element(el))) =
            self.nodes.get_mut(id).and_then(|n| n.as_mut())
        else {
            return None;
        };
        let pos = el.attributes.iter().position(|(k, _)| k == name)?;
        Some(el.attributes.remove(pos).1)
    }

    /// Toggle attribute `name` on element `id` (WHATWG DOM
    /// `toggleAttribute` §4.3): remove it when present, otherwise set
    /// it to `force.unwrap_or("")`. When `force` is given it wins
    /// both ways. Returns the resulting presence. `false` when `id`
    /// is not an element.
    pub fn toggle_attribute(&mut self, id: NodeId, name: &str, force: Option<bool>) -> bool {
        let present = self.has_attribute(id, name);
        let want = force.unwrap_or(!present);
        if want {
            if present {
                // Already present: force-true keeps the existing
                // value untouched.
                return true;
            }
            // `set_attribute` errors only for non-elements; the
            // presence probe above already established this node is
            // one, and there is no fallible step in between.
            self.set_attribute(id, name, "").is_ok()
        } else {
            self.remove_attribute(id, name);
            false
        }
    }

    /// Lower-case an attribute name the way DOM `setAttribute`
    /// does for HTML elements (WHATWG DOM §4.3: in an HTML
    /// document the name is converted to ASCII lowercase). The
    /// arena itself stores names exactly as given; IDL-layer
    /// callers normalise through here.
    #[must_use]
    pub fn html_attribute_name(name: &str) -> String {
        name.to_ascii_lowercase()
    }

    /// Live `childNodes` list for `id` (re-reads the tree).
    #[must_use]
    pub fn child_node_list(&self, id: NodeId) -> NodeList {
        NodeList::LiveChildren(id)
    }

    /// Static `NodeList` snapshot of `ids` (query results).
    #[must_use]
    pub fn static_node_list(&self, ids: Vec<NodeId>) -> NodeList {
        let _ = self;
        NodeList::Static(ids)
    }

    /// Live `children` HTMLCollection for `id` (element
    /// children only, re-reads the tree).
    #[must_use]
    pub fn element_children(&self, id: NodeId) -> HTMLCollection {
        HTMLCollection::LiveElementChildren(id)
    }

    /// Static `HTMLCollection` snapshot of `ids`; non-element
    /// ids are filtered out on resolution.
    #[must_use]
    pub fn static_html_collection(&self, ids: Vec<NodeId>) -> HTMLCollection {
        let _ = self;
        HTMLCollection::Static(ids)
    }

    /// Descendant elements (not including `id` itself) whose
    /// tag equals `tag` (ASCII case-insensitive), in tree order.
    /// The static snapshot behind `getElementsByTagName`-style
    /// queries.
    #[must_use]
    pub fn descendants_by_tag(&self, id: NodeId, tag: &str) -> Vec<NodeId> {
        self.descendants(id)
            .map(|(nid, _)| nid)
            .filter(|&nid| nid != id)
            .filter(|&nid| {
                self.get_tag(nid)
                    .is_some_and(|t| t.eq_ignore_ascii_case(tag))
            })
            .collect()
    }

    /// Snapshot [`NamedNodeMap`] of element `id`'s attributes,
    /// or `None` when `id` is not an element.
    #[must_use]
    pub fn named_node_map(&self, id: NodeId) -> Option<NamedNodeMap> {
        let attrs = self
            .get_attributes(id)?
            .iter()
            .map(|(name, value)| Attr {
                name: name.clone(),
                value: value.clone(),
            })
            .collect();
        Some(NamedNodeMap { attrs })
    }

    /// The [`Attr`] named `name` on element `id`, if present.
    #[must_use]
    pub fn get_named_item(&self, id: NodeId, name: &str) -> Option<Attr> {
        self.get_attribute(id, name).map(|value| Attr {
            name: name.to_string(),
            value: value.to_string(),
        })
    }

    /// Set attribute `attr` on element `id`, returning the
    /// replaced attribute if one was present (`setNamedItem`).
    pub fn set_named_item(&mut self, id: NodeId, attr: Attr) -> Result<Option<Attr>> {
        let old = self.get_named_item(id, &attr.name);
        self.set_attribute(id, &attr.name, &attr.value)?;
        Ok(old)
    }

    /// Remove and return the attribute named `name` from
    /// element `id` (`removeNamedItem`); `None` when absent.
    pub fn remove_named_item(&mut self, id: NodeId, name: &str) -> Option<Attr> {
        let value = self.remove_attribute(id, name)?;
        Some(Attr {
            name: name.to_string(),
            value,
        })
    }

    /// Bind a [`DomTokenList`] view to `attribute` of element
    /// `id` (no state is copied; the view reads through).
    #[must_use]
    pub fn token_list(&self, id: NodeId, attribute: &str) -> DomTokenList {
        let _ = self;
        DomTokenList {
            element: id,
            attribute: attribute.to_string(),
        }
    }

    /// The `classList` view of element `id`.
    #[must_use]
    pub fn class_token_list(&self, id: NodeId) -> DomTokenList {
        self.token_list(id, "class")
    }

    /// Value of the `dataset` property on element `id`.
    #[must_use]
    pub fn dataset_get(&self, id: NodeId, property: &str) -> Option<String> {
        let attribute = dataset_attribute_name(property)?;
        self.get_attribute(id, &attribute).map(ToString::to_string)
    }

    /// Set the `dataset` property on element `id`.
    ///
    /// Errors when `property` has no valid attribute form (see
    /// [`dataset_attribute_name`]) or `id` is not an element.
    pub fn dataset_set(&mut self, id: NodeId, property: &str, value: &str) -> Result<()> {
        let attribute = dataset_attribute_name(property).ok_or_else(|| {
            Error::Dom(format!(
                "Invalid dataset property name {property:?}: contains '-' followed by a lowercase letter, or is empty"
            ))
        })?;
        self.set_attribute(id, &attribute, value)
    }

    /// Delete the `dataset` property from element `id`;
    /// returns whether it was present.
    pub fn dataset_delete(&mut self, id: NodeId, property: &str) -> bool {
        let Some(attribute) = dataset_attribute_name(property) else {
            return false;
        };
        self.remove_attribute(id, &attribute).is_some()
    }

    /// Supported `dataset` property names on element `id`, in
    /// attribute order.
    #[must_use]
    pub fn dataset_names(&self, id: NodeId) -> Vec<String> {
        let Some(attrs) = self.get_attributes(id) else {
            return Vec::new();
        };
        attrs
            .iter()
            .filter_map(|(name, _)| dataset_property_name(name))
            .collect()
    }

    /// Reflected string attribute: the value of `attribute`, or
    /// the empty string when absent (WHATWG HTML reflected
    /// reflected-string IDL attributes such as `id`/`title`).
    #[must_use]
    pub fn reflected_string(&self, id: NodeId, attribute: &str) -> String {
        self.get_attribute(id, attribute).unwrap_or("").to_string()
    }

    /// Set reflected string attribute `attribute` (the name is
    /// HTML-lowercased): setting always writes the content
    /// attribute, per reflected-IDL semantics.
    pub fn set_reflected_string(&mut self, id: NodeId, attribute: &str, value: &str) -> Result<()> {
        let name = Self::html_attribute_name(attribute);
        self.set_attribute(id, &name, value)
    }

    /// `id` reflection (WHATWG HTML §3.2.3).
    #[must_use]
    pub fn reflected_id(&self, id: NodeId) -> String {
        self.reflected_string(id, "id")
    }

    /// Set the `id` reflection.
    pub fn set_reflected_id(&mut self, id: NodeId, value: &str) -> Result<()> {
        self.set_reflected_string(id, "id", value)
    }

    /// `className` reflection over the `class` attribute.
    #[must_use]
    pub fn reflected_class_name(&self, id: NodeId) -> String {
        self.reflected_string(id, "class")
    }

    /// Set the `className` reflection.
    pub fn set_reflected_class_name(&mut self, id: NodeId, value: &str) -> Result<()> {
        self.set_reflected_string(id, "class", value)
    }

    /// `title` reflection.
    #[must_use]
    pub fn reflected_title(&self, id: NodeId) -> String {
        self.reflected_string(id, "title")
    }

    /// Set the `title` reflection.
    pub fn set_reflected_title(&mut self, id: NodeId, value: &str) -> Result<()> {
        self.set_reflected_string(id, "title", value)
    }

    /// `hidden` reflection: presence of the `hidden` attribute.
    /// (The enumerated `hidden=until-found` keyword arrives
    /// with the rendering work; presence is the boolean half.)
    #[must_use]
    pub fn reflected_hidden(&self, id: NodeId) -> bool {
        self.has_attribute(id, "hidden")
    }

    /// Set the `hidden` reflection: `true` writes the empty
    /// attribute, `false` removes it.
    pub fn set_reflected_hidden(&mut self, id: NodeId, hidden: bool) -> Result<()> {
        if hidden {
            self.set_attribute(id, "hidden", "")
        } else {
            self.remove_attribute(id, "hidden");
            Ok(())
        }
    }

    /// `tabIndex` reflection (HTML Standard tabIndex getter
    /// steps): a present, parsable `tabindex` attribute in
    /// `long` range wins; absent/unparsable/out-of-range yields
    /// `0` for `a`, `area`, `button`, `frame`, `iframe`,
    /// `input`, `object`, `select`, `textarea`, and a `summary`
    /// whose parent is a `details` element, else `-1`.
    #[must_use]
    pub fn reflected_tabindex(&self, id: NodeId) -> i64 {
        if let Some(raw) = self.get_attribute(id, "tabindex") {
            if let Some(value) = parse_html_integer(raw) {
                if (i32::MIN as i64..=i32::MAX as i64).contains(&value) {
                    return value;
                }
            }
        }
        match self.get_tag(id) {
            Some(
                "a" | "area" | "button" | "frame" | "iframe" | "input" | "object" | "select"
                | "textarea",
            ) => 0,
            Some("summary")
                if self.get_parent(id).and_then(|parent| self.get_tag(parent))
                    == Some("details") =>
            {
                0
            }
            _ => -1,
        }
    }

    /// Set the `tabIndex` reflection.
    pub fn set_reflected_tabindex(&mut self, id: NodeId, value: i64) -> Result<()> {
        self.set_attribute(id, "tabindex", &value.to_string())
    }

    /// `contentEditable` reflection (enumerated, HTML
    /// Standard): `"true"` for the True state (value `""` or
    /// `"true"`, case-insensitive), `"plaintext-only"`, and
    /// `"false"` for their keywords; `"inherit"` when absent or
    /// any other (invalid) value.
    #[must_use]
    pub fn reflected_content_editable(&self, id: NodeId) -> String {
        match self.get_attribute(id, "contenteditable") {
            Some(v) if v.eq_ignore_ascii_case("plaintext-only") => "plaintext-only".to_string(),
            Some(v) if v.eq_ignore_ascii_case("false") => "false".to_string(),
            Some(v) if v.is_empty() || v.eq_ignore_ascii_case("true") => "true".to_string(),
            _ => "inherit".to_string(),
        }
    }

    /// Set the `contentEditable` reflection: case-insensitive
    /// `"inherit"` removes the attribute; `"true"` /
    /// `"plaintext-only"` / `"false"` write that exact string;
    /// anything else is a `SyntaxError` (spec) and errors here
    /// without mutating the element.
    pub fn set_reflected_content_editable(&mut self, id: NodeId, value: &str) -> Result<()> {
        if value.eq_ignore_ascii_case("inherit") {
            self.remove_attribute(id, "contenteditable");
            Ok(())
        } else if value.eq_ignore_ascii_case("true") {
            self.set_attribute(id, "contenteditable", "true")
        } else if value.eq_ignore_ascii_case("plaintext-only") {
            self.set_attribute(id, "contenteditable", "plaintext-only")
        } else if value.eq_ignore_ascii_case("false") {
            self.set_attribute(id, "contenteditable", "false")
        } else {
            Err(Error::Dom(format!(
                "SyntaxError: {value:?} is not a valid contentEditable value (expected \"true\", \"plaintext-only\", \"false\", or \"inherit\")"
            )))
        }
    }

    /// `inert` reflection: presence of the `inert` attribute.
    #[must_use]
    pub fn reflected_inert(&self, id: NodeId) -> bool {
        self.has_attribute(id, "inert")
    }

    /// Set the `inert` reflection.
    pub fn set_reflected_inert(&mut self, id: NodeId, inert: bool) -> Result<()> {
        if inert {
            self.set_attribute(id, "inert", "")
        } else {
            self.remove_attribute(id, "inert");
            Ok(())
        }
    }

    /// `popover` reflection (enumerated, HTML Standard §6.12,
    /// limited to known values): `""` when absent (No Popover
    /// state), `"auto"` for the empty value (empty-value
    /// default) and `"auto"`, `"manual"` for `"manual"` and for
    /// any other invalid value (invalid-value default),
    /// `"hint"` for `"hint"` — all ASCII case-insensitive.
    #[must_use]
    pub fn reflected_popover(&self, id: NodeId) -> String {
        match self.get_attribute(id, "popover") {
            None => String::new(),
            Some(v) if v.eq_ignore_ascii_case("manual") => "manual".to_string(),
            Some(v) if v.eq_ignore_ascii_case("hint") => "hint".to_string(),
            Some(v) if v.is_empty() || v.eq_ignore_ascii_case("auto") => "auto".to_string(),
            Some(_) => "manual".to_string(),
        }
    }

    /// Set the `popover` reflection: generic reflected-IDL
    /// setter, so the value is stored exactly as given (no
    /// case normalisation — `el.popover = "aUtO"` leaves the
    /// content attribute `"aUtO"`, which still reflects as the
    /// Auto state).
    pub fn set_reflected_popover(&mut self, id: NodeId, value: &str) -> Result<()> {
        self.set_attribute(id, "popover", value)
    }

    /// `(name, public_id, system_id)` of the document's
    /// DOCTYPE node, if the document has one.
    #[must_use]
    pub fn document_type(&self) -> Option<(String, String, String)> {
        let dt = self.get_document_type(self.doctype_id()?)?;
        Some((dt.name.clone(), dt.public_id.clone(), dt.system_id.clone()))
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
    ///
    /// The attribute name is stored exactly as given. DOM
    /// `setAttribute` on an HTML element lower-cases the name
    /// (WHATWG DOM §4.3); that normalisation belongs to the IDL
    /// layer above this arena — see
    /// [`Dom::html_attribute_name`] usages in the JS bindings.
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

    /// Check whether `candidate` is `target` or an ancestor of `target`.
    fn is_inclusive_ancestor(&self, candidate: NodeId, target: NodeId) -> bool {
        self.ancestors(target).any(|anc| anc == candidate)
    }

    /// Detach `child` from its current parent, if it has one.
    fn detach_from_parent(&mut self, child: NodeId) {
        if let Some(old_parent) = self.get_parent(child) {
            let _ = self.remove_child(old_parent, child);
        }
    }

    /// Insert `new_child` into `parent` immediately before
    /// `reference_child` (or at the end when `reference_child` is `None`).
    /// Rejects cyclic insertions (`new_child` is an inclusive
    /// ancestor of `parent`).
    pub fn insert_before(
        &mut self,
        parent: NodeId,
        new_child: NodeId,
        reference_child: Option<NodeId>,
    ) -> Result<()> {
        if parent >= self.nodes.len() || new_child >= self.nodes.len() {
            return Err(Error::Dom("Invalid node ID".to_string()));
        }
        if self.is_inclusive_ancestor(new_child, parent) {
            return Err(Error::Dom(
                "HierarchyRequestError: cannot insert an ancestor as a child".to_string(),
            ));
        }
        let Some(ref_id) = reference_child else {
            self.detach_from_parent(new_child);
            return self.append_child(parent, new_child);
        };
        if ref_id == new_child {
            // Inserting a node before itself is a no-op if already in `parent`.
            if self.get_parent(new_child) == Some(parent) {
                return Ok(());
            }
        }
        let children = self
            .get_children(parent)
            .ok_or_else(|| Error::Dom("Parent cannot have children".to_string()))?;
        if !children.contains(&ref_id) {
            return Err(Error::Dom(
                "NotFoundError: reference child is not a child of parent".to_string(),
            ));
        }
        self.detach_from_parent(new_child);
        let pos = self
            .get_children(parent)
            .and_then(|list| list.iter().position(|&c| c == ref_id))
            .ok_or_else(|| {
                Error::Dom("NotFoundError: reference child is not a child of parent".to_string())
            })?;
        self.insert_child(parent, pos, new_child)
    }

    /// Replace `old_child` in `parent` with `new_child`, returning
    /// `old_child`. Rejects cyclic replacements.
    pub fn replace_child(
        &mut self,
        parent: NodeId,
        new_child: NodeId,
        old_child: NodeId,
    ) -> Result<NodeId> {
        if parent >= self.nodes.len()
            || new_child >= self.nodes.len()
            || old_child >= self.nodes.len()
        {
            return Err(Error::Dom("Invalid node ID".to_string()));
        }
        if self.is_inclusive_ancestor(new_child, parent) {
            return Err(Error::Dom(
                "HierarchyRequestError: cannot insert an ancestor as a child".to_string(),
            ));
        }
        if new_child == old_child {
            let children = self
                .get_children(parent)
                .ok_or_else(|| Error::Dom("Parent cannot have children".to_string()))?;
            if !children.contains(&old_child) {
                return Err(Error::Dom(
                    "NotFoundError: old child is not a child of parent".to_string(),
                ));
            }
            return Ok(old_child);
        }
        let children = self
            .get_children(parent)
            .ok_or_else(|| Error::Dom("Parent cannot have children".to_string()))?;
        if !children.contains(&old_child) {
            return Err(Error::Dom(
                "NotFoundError: old child is not a child of parent".to_string(),
            ));
        }
        self.detach_from_parent(new_child);
        let pos = self
            .get_children(parent)
            .and_then(|list| list.iter().position(|&c| c == old_child))
            .ok_or_else(|| {
                Error::Dom("NotFoundError: old child is not a child of parent".to_string())
            })?;
        self.remove_child(parent, old_child)?;
        self.insert_child(parent, pos, new_child)?;
        Ok(old_child)
    }

    /// Remove all children of `parent` (clearing their parent pointers).
    pub fn clear_children(&mut self, parent: NodeId) -> Result<()> {
        let children = self
            .get_children(parent)
            .ok_or_else(|| Error::Dom("Parent cannot have children".to_string()))?;
        for child in children {
            self.remove_child(parent, child)?;
        }
        Ok(())
    }

    /// Clone node `id` (and iteratively all its descendants when
    /// `deep` is true). Stack-safe for arbitrarily deep subtrees.
    pub fn clone_node(&mut self, id: NodeId, deep: bool) -> Result<NodeId> {
        let root_clone = self.clone_shallow(id)?;
        if !deep {
            return Ok(root_clone);
        }
        let mut stack: Vec<(NodeId, NodeId)> = vec![(id, root_clone)];
        while let Some((orig_id, clone_id)) = stack.pop() {
            if let Some(children) = self.get_children(orig_id) {
                for orig_child in children {
                    let child_clone = self.clone_shallow(orig_child)?;
                    self.append_child(clone_id, child_clone)?;
                    stack.push((orig_child, child_clone));
                }
            }
        }
        Ok(root_clone)
    }

    fn clone_shallow(&mut self, id: NodeId) -> Result<NodeId> {
        match self.nodes.get(id).and_then(|n| n.as_ref()) {
            Some(NodeRecord::Node(Node::Element(el))) => {
                let tag = el.tag.clone();
                let namespace = el.namespace;
                let attrs = el.attributes.clone();
                let is_inert = self.inert_scripts.contains(&id);
                let cloned = self.create_element_ns(&tag, namespace);
                if let Some(NodeRecord::Node(Node::Element(target))) = &mut self.nodes[cloned] {
                    target.attributes = attrs;
                }
                if is_inert {
                    self.inert_scripts.insert(cloned);
                }
                Ok(cloned)
            }
            Some(NodeRecord::Node(Node::Text(t))) => {
                let content = t.content.clone();
                Ok(self.create_text(&content))
            }
            Some(NodeRecord::Node(Node::Comment(c))) => {
                let content = c.content.clone();
                Ok(self.create_comment(&content))
            }
            Some(NodeRecord::DocumentFragment(_)) => Ok(self.create_document_fragment()),
            Some(NodeRecord::DocumentType(dt)) => {
                let name = dt.name.clone();
                let pub_id = dt.public_id.clone();
                let sys_id = dt.system_id.clone();
                Ok(self.create_document_type(&name, &pub_id, &sys_id))
            }
            Some(NodeRecord::Node(Node::Document(_))) => Err(Error::Dom(
                "NotSupportedError: cannot clone Document node".to_string(),
            )),
            None => Err(Error::Dom("Invalid node ID".to_string())),
        }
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

impl DomTokenList {
    /// Tokens currently in the backing attribute, split on
    /// ASCII whitespace with duplicates collapsed (first
    /// occurrence wins), per `DOMTokenList` sync semantics.
    #[must_use]
    pub fn tokens(&self, dom: &Dom) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        if let Some(value) = dom.get_attribute(self.element, &self.attribute) {
            for token in value.split_ascii_whitespace() {
                if !out.iter().any(|t| t == token) {
                    out.push(token.to_string());
                }
            }
        }
        out
    }

    /// Number of tokens currently in the list.
    #[must_use]
    pub fn len(&self, dom: &Dom) -> usize {
        self.tokens(dom).len()
    }

    /// Whether the list is currently empty.
    #[must_use]
    pub fn is_empty(&self, dom: &Dom) -> bool {
        self.tokens(dom).is_empty()
    }

    /// The `index`-th token (0-based), if any.
    #[must_use]
    pub fn item(&self, dom: &Dom, index: usize) -> Option<String> {
        self.tokens(dom).into_iter().nth(index)
    }

    /// The backing attribute value: tokens joined by single
    /// spaces.
    #[must_use]
    pub fn value(&self, dom: &Dom) -> String {
        self.tokens(dom).join(" ")
    }

    /// Whether `token` is in the list.
    #[must_use]
    pub fn contains(&self, dom: &Dom, token: &str) -> bool {
        self.tokens(dom).iter().any(|t| t == token)
    }

    /// Add tokens (duplicates ignored, order preserved).
    ///
    /// Errors when any token is empty (spec `SyntaxError`) or
    /// contains ASCII whitespace (`InvalidCharacterError`), or
    /// when the element is not an element node.
    pub fn add(&self, dom: &mut Dom, tokens: &[&str]) -> Result<()> {
        for token in tokens {
            validate_token(token)?;
        }
        let mut current = self.tokens(dom);
        for token in tokens {
            if !current.iter().any(|t| t == token) {
                current.push((*token).to_string());
            }
        }
        dom.set_attribute(self.element, &self.attribute, &current.join(" "))
    }

    /// Remove tokens (absent tokens are ignored).
    ///
    /// Errors on invalid tokens as in [`DomTokenList::add`].
    pub fn remove(&self, dom: &mut Dom, tokens: &[&str]) -> Result<()> {
        for token in tokens {
            validate_token(token)?;
        }
        let current: Vec<String> = self
            .tokens(dom)
            .into_iter()
            .filter(|t| !tokens.iter().any(|rm| rm == t))
            .collect();
        dom.set_attribute(self.element, &self.attribute, &current.join(" "))
    }

    /// Toggle `token`: remove it when present, add it when
    /// absent. `force` overrides both directions. Returns the
    /// resulting presence.
    ///
    /// Errors on an invalid token as in [`DomTokenList::add`].
    pub fn toggle(&self, dom: &mut Dom, token: &str, force: Option<bool>) -> Result<bool> {
        validate_token(token)?;
        let present = self.contains(dom, token);
        let want = force.unwrap_or(!present);
        if want {
            if !present {
                self.add(dom, &[token])?;
            }
            Ok(true)
        } else {
            if present {
                self.remove(dom, &[token])?;
            }
            Ok(false)
        }
    }

    /// Replace `old_token` with `new_token` (Infra "replace
    /// within set"): the replacement lands at the earlier of the
    /// two tokens' positions and the other occurrence is
    /// removed, so replacing `"a"` with `"c"` in `«a, b, c»`
    /// gives `«c, b»`. Replacing a token with itself is a no-op
    /// (still returns `true`). Returns `false` (changing
    /// nothing) when `old_token` is absent.
    ///
    /// Errors on invalid tokens as in [`DomTokenList::add`].
    pub fn replace(&self, dom: &mut Dom, old_token: &str, new_token: &str) -> Result<bool> {
        validate_token(old_token)?;
        validate_token(new_token)?;
        let mut current = self.tokens(dom);
        let Some(pos) = current.iter().position(|t| t == old_token) else {
            return Ok(false);
        };
        if old_token == new_token {
            return Ok(true);
        }
        match current.iter().position(|t| t == new_token) {
            // Replacement already present earlier: it stays,
            // the old token is removed.
            Some(new_pos) if new_pos < pos => {
                current.remove(pos);
            }
            // Replacement present later: old slot becomes the
            // replacement, later occurrence removed.
            Some(new_pos) => {
                current[pos] = new_token.to_string();
                current.remove(new_pos);
            }
            None => current[pos] = new_token.to_string(),
        };
        dom.set_attribute(self.element, &self.attribute, &current.join(" "))?;
        Ok(true)
    }

    /// Set the backing attribute from an explicit token slice
    /// (`DOMTokenList.value` setter): split/validate each token,
    /// deduplicate preserving order.
    pub fn set_tokens(&self, dom: &mut Dom, tokens: &[&str]) -> Result<()> {
        for token in tokens {
            validate_token(token)?;
        }
        let mut deduped: Vec<String> = Vec::new();
        for token in tokens {
            if !deduped.iter().any(|t| t == token) {
                deduped.push((*token).to_string());
            }
        }
        dom.set_attribute(self.element, &self.attribute, &deduped.join(" "))
    }
}

/// Parse an HTML integer (WHATWG "rules for parsing integers"):
/// skip leading ASCII whitespace, optional `+`/`-`, then at
/// least one ASCII digit; trailing characters are ignored.
/// Returns `None` on no digits or overflow.
fn parse_html_integer(raw: &str) -> Option<i64> {
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    let start = i;
    if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
        i += 1;
    }
    let digits_start = i;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i == digits_start {
        return None;
    }
    raw[start..i].parse::<i64>().ok()
}

/// Validate one token for [`DomTokenList`] mutation: non-empty
/// and free of ASCII whitespace (spec `SyntaxError` /
/// `InvalidCharacterError`).
fn validate_token(token: &str) -> Result<()> {
    if token.is_empty() {
        return Err(Error::Dom(
            "DOMTokenList token must not be empty".to_string(),
        ));
    }
    if token.chars().any(|c| c.is_ascii_whitespace()) {
        return Err(Error::Dom(format!(
            "DOMTokenList token {token:?} contains whitespace"
        )));
    }
    Ok(())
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

    #[test]
    fn test_attribute_get_has_remove_toggle() {
        let mut dom = Dom::new();
        let div = dom.create_element("div");
        assert_eq!(dom.get_attribute(div, "id"), None);
        assert!(!dom.has_attribute(div, "id"));
        dom.set_attribute(div, "id", "main").unwrap();
        assert_eq!(dom.get_attribute(div, "id"), Some("main"));
        assert!(dom.has_attribute(div, "id"));
        // toggle: absent -> present (empty), present -> absent
        assert!(dom.toggle_attribute(div, "hidden", None));
        assert_eq!(dom.get_attribute(div, "hidden"), Some(""));
        assert!(!dom.toggle_attribute(div, "hidden", None));
        assert!(!dom.has_attribute(div, "hidden"));
        // force wins both ways
        assert!(dom.toggle_attribute(div, "hidden", Some(true)));
        assert!(dom.toggle_attribute(div, "hidden", Some(true)));
        assert!(dom.has_attribute(div, "hidden"));
        // force-true on a present attribute keeps its value
        dom.set_attribute(div, "hidden", "until-found").unwrap();
        assert!(dom.toggle_attribute(div, "hidden", Some(true)));
        assert_eq!(dom.get_attribute(div, "hidden"), Some("until-found"));
        assert!(!dom.toggle_attribute(div, "hidden", Some(false)));
        assert!(!dom.has_attribute(div, "hidden"));
        // remove returns the old value once
        dom.set_attribute(div, "title", "t").unwrap();
        assert_eq!(dom.remove_attribute(div, "title"), Some("t".to_string()));
        assert_eq!(dom.remove_attribute(div, "title"), None);
        // non-element: no attribute surface
        let text = dom.create_text("x");
        assert_eq!(dom.get_attribute(text, "id"), None);
        assert!(!dom.has_attribute(text, "id"));
        assert_eq!(Dom::html_attribute_name("DATA-FOO"), "data-foo");
    }

    #[test]
    fn test_child_node_list_live_vs_static() {
        let mut dom = Dom::new();
        let div = dom.create_element("div");
        let a = dom.create_element("a");
        let t = dom.create_text("hi");
        dom.append_child(div, a).unwrap();
        dom.append_child(div, t).unwrap();
        let live = dom.child_node_list(div);
        let frozen = dom.static_node_list(vec![a]);
        assert_eq!(live.len(&dom), 2);
        assert_eq!(live.item(&dom, 1), Some(t));
        assert_eq!(frozen.len(&dom), 1);
        let b = dom.create_element("b");
        dom.append_child(div, b).unwrap();
        // live re-reads; static stays frozen
        assert_eq!(live.len(&dom), 3);
        assert_eq!(live.item(&dom, 2), Some(b));
        assert_eq!(frozen.len(&dom), 1);
        assert_eq!(frozen.item(&dom, 0), Some(a));
        assert_eq!(live.item(&dom, 99), None);
    }

    #[test]
    fn test_html_collection_elements_only_and_named_item() {
        let mut dom = Dom::new();
        let div = dom.create_element("div");
        let a = dom.create_element("section");
        dom.set_attribute(a, "id", "first").unwrap();
        let t = dom.create_text("hi");
        let b = dom.create_element("p");
        dom.append_child(div, a).unwrap();
        dom.append_child(div, t).unwrap();
        dom.append_child(div, b).unwrap();
        let coll = dom.element_children(div);
        assert_eq!(coll.len(&dom), 2);
        assert_eq!(coll.item(&dom, 0), Some(a));
        assert_eq!(coll.item(&dom, 1), Some(b));
        assert_eq!(coll.named_item(&dom, "first"), Some(a));
        assert_eq!(coll.named_item(&dom, "nope"), None);
        // static snapshot filters non-elements on resolution
        let frozen = dom.static_html_collection(vec![a, t, b]);
        assert_eq!(frozen.len(&dom), 2);
        // tag query is case-insensitive and tree-ordered
        assert_eq!(dom.descendants_by_tag(div, "SECTION"), vec![a]);
        assert_eq!(dom.descendants_by_tag(div, "p"), vec![b]);
        // the start element itself is never included
        assert_eq!(dom.descendants_by_tag(div, "div"), Vec::<NodeId>::new());
        let inner = dom.create_element("div");
        dom.append_child(div, inner).unwrap();
        assert_eq!(dom.descendants_by_tag(div, "div"), vec![inner]);
    }

    #[test]
    fn test_named_node_map_surface() {
        let mut dom = Dom::new();
        let div = dom.create_element("div");
        dom.set_attribute(div, "id", "main").unwrap();
        dom.set_attribute(div, "class", "box").unwrap();
        let map = dom.named_node_map(div).expect("element map");
        assert_eq!(map.len(), 2);
        assert!(!map.is_empty());
        assert_eq!(map.item(0).map(|a| a.name.as_str()), Some("id"));
        assert_eq!(map.item(1).map(|a| a.value.as_str()), Some("box"));
        assert_eq!(map.item(9), None);
        assert_eq!(
            map.get_named_item("id"),
            Some(&Attr {
                name: "id".to_string(),
                value: "main".to_string()
            })
        );
        assert_eq!(
            dom.get_named_item(div, "class").map(|a| a.value),
            Some("box".to_string())
        );
        let old = dom
            .set_named_item(
                div,
                Attr {
                    name: "id".to_string(),
                    value: "renamed".to_string(),
                },
            )
            .unwrap();
        assert_eq!(old.map(|a| a.value), Some("main".to_string()));
        assert_eq!(dom.get_attribute(div, "id"), Some("renamed"));
        let removed = dom.remove_named_item(div, "class").expect("removed");
        assert_eq!(removed.value, "box");
        assert_eq!(dom.remove_named_item(div, "class"), None);
        assert_eq!(dom.named_node_map(div).map(|m| m.len()), Some(1));
        // non-element has no map
        let text = dom.create_text("x");
        assert!(dom.named_node_map(text).is_none());
    }

    #[test]
    fn test_dom_token_list_class() {
        let mut dom = Dom::new();
        let div = dom.create_element("div");
        dom.set_attribute(div, "class", "alpha  beta alpha")
            .unwrap();
        let list = dom.class_token_list(div);
        // split on whitespace, dedupe first-wins
        assert_eq!(list.tokens(&dom), vec!["alpha", "beta"]);
        assert_eq!(list.len(&dom), 2);
        assert_eq!(list.item(&dom, 1), Some("beta".to_string()));
        assert!(list.contains(&dom, "alpha"));
        assert!(!list.contains(&dom, "gamma"));
        assert_eq!(list.value(&dom), "alpha beta");
        list.add(&mut dom, &["gamma", "alpha"]).unwrap();
        assert_eq!(dom.get_attribute(div, "class"), Some("alpha beta gamma"));
        list.remove(&mut dom, &["beta", "absent"]).unwrap();
        assert_eq!(list.tokens(&dom), vec!["alpha", "gamma"]);
        // toggle + force
        assert!(!list.toggle(&mut dom, "gamma", None).unwrap());
        assert!(list.toggle(&mut dom, "gamma", None).unwrap());
        assert!(list.toggle(&mut dom, "gamma", Some(true)).unwrap());
        assert!(list.contains(&dom, "gamma"));
        // replace preserves position; absent old is a no-op false
        assert!(list.replace(&mut dom, "alpha", "omega").unwrap());
        assert_eq!(list.tokens(&dom), vec!["omega", "gamma"]);
        assert!(!list.replace(&mut dom, "absent", "x").unwrap());
        // Infra replace-within-set: replacement takes the
        // earlier slot, the other occurrence is removed
        assert!(list.replace(&mut dom, "omega", "gamma").unwrap());
        assert_eq!(list.tokens(&dom), vec!["gamma"]);
        // replacing a token with itself is a no-op, not a removal
        assert!(list.replace(&mut dom, "gamma", "gamma").unwrap());
        assert_eq!(list.tokens(&dom), vec!["gamma"]);
        // spec example: «a, b, c» replace a->c gives «c, b»
        list.set_tokens(&mut dom, &["a", "b", "c"]).unwrap();
        assert!(list.replace(&mut dom, "a", "c").unwrap());
        assert_eq!(list.tokens(&dom), vec!["c", "b"]);
        assert!(list.replace(&mut dom, "b", "c").unwrap());
        assert_eq!(list.tokens(&dom), vec!["c"]);
        // validation: empty and whitespace tokens error, no mutation
        assert!(list.add(&mut dom, &[""]).is_err());
        assert!(list.add(&mut dom, &["a b"]).is_err());
        assert!(list.toggle(&mut dom, "a\tb", None).is_err());
        assert_eq!(list.tokens(&dom), vec!["c"]);
        list.set_tokens(&mut dom, &["x", "x", "y"]).unwrap();
        assert_eq!(list.value(&dom), "x y");
    }

    #[test]
    fn test_dataset_conversions_and_surface() {
        assert_eq!(
            dataset_attribute_name("fooBar"),
            Some("data-foo-bar".to_string())
        );
        assert_eq!(dataset_attribute_name("x"), Some("data-x".to_string()));
        assert_eq!(dataset_attribute_name(""), None);
        assert_eq!(dataset_attribute_name("foo-bar"), None);
        assert_eq!(
            dataset_property_name("data-foo-bar"),
            Some("fooBar".to_string())
        );
        assert_eq!(dataset_property_name("data-x"), Some("x".to_string()));
        assert_eq!(dataset_property_name("data-"), None);
        assert_eq!(dataset_property_name("data--lead"), None);
        assert_eq!(dataset_property_name("id"), None);
        // round trip through the Dom surface
        let mut dom = Dom::new();
        let div = dom.create_element("div");
        dom.dataset_set(div, "userId", "42").unwrap();
        assert_eq!(dom.get_attribute(div, "data-user-id"), Some("42"));
        assert_eq!(dom.dataset_get(div, "userId"), Some("42".to_string()));
        assert_eq!(dom.dataset_get(div, "missing"), None);
        assert!(dom.dataset_set(div, "bad-name", "v").is_err());
        dom.set_attribute(div, "data-theme-name", "dark").unwrap();
        dom.set_attribute(div, "id", "not-data").unwrap();
        assert_eq!(
            dom.dataset_names(div),
            vec!["userId".to_string(), "themeName".to_string()]
        );
        assert!(dom.dataset_delete(div, "themeName"));
        assert!(!dom.dataset_delete(div, "themeName"));
        assert_eq!(dom.dataset_names(div), vec!["userId".to_string()]);
    }

    #[test]
    fn test_global_attribute_reflection() {
        let mut dom = Dom::new();
        let div = dom.create_element("div");
        let btn = dom.create_element("button");
        // reflected strings default to ""
        assert_eq!(dom.reflected_id(div), "");
        dom.set_reflected_id(div, "main").unwrap();
        assert_eq!(dom.get_attribute(div, "id"), Some("main"));
        dom.set_reflected_class_name(div, "a b").unwrap();
        assert_eq!(dom.reflected_class_name(div), "a b");
        dom.set_reflected_title(div, "Hello").unwrap();
        assert_eq!(dom.reflected_title(div), "Hello");
        // setter lower-cases the attribute name
        dom.set_reflected_string(div, "DATA-X", "1").unwrap();
        assert_eq!(dom.get_attribute(div, "data-x"), Some("1"));
        // hidden boolean reflection
        assert!(!dom.reflected_hidden(div));
        dom.set_reflected_hidden(div, true).unwrap();
        assert!(dom.reflected_hidden(div));
        dom.set_reflected_hidden(div, false).unwrap();
        assert!(!dom.reflected_hidden(div));
        // tabindex: explicit parses; spec default-0 element set
        // (a any, area, button, frame, iframe, input, object,
        // select, textarea, summary-in-details); else -1
        assert_eq!(dom.reflected_tabindex(div), -1);
        assert_eq!(dom.reflected_tabindex(btn), 0);
        let link = dom.create_element("a");
        assert_eq!(dom.reflected_tabindex(link), 0);
        dom.set_attribute(link, "href", "#x").unwrap();
        assert_eq!(dom.reflected_tabindex(link), 0);
        for tag in [
            "area", "frame", "iframe", "input", "object", "select", "textarea",
        ] {
            let el = dom.create_element(tag);
            assert_eq!(dom.reflected_tabindex(el), 0, "{tag} default");
        }
        let details = dom.create_element("details");
        let summary = dom.create_element("summary");
        dom.append_child(details, summary).unwrap();
        assert_eq!(dom.reflected_tabindex(summary), 0);
        let loose_summary = dom.create_element("summary");
        assert_eq!(dom.reflected_tabindex(loose_summary), -1);
        dom.set_reflected_tabindex(div, 3).unwrap();
        assert_eq!(dom.reflected_tabindex(div), 3);
        dom.set_attribute(div, "tabindex", "bogus").unwrap();
        assert_eq!(dom.reflected_tabindex(div), -1);
        dom.set_attribute(div, "tabindex", " 4junk").unwrap();
        assert_eq!(dom.reflected_tabindex(div), 4);
        dom.set_attribute(div, "tabindex", "9999999999").unwrap();
        assert_eq!(dom.reflected_tabindex(div), -1);
        // contenteditable enumerated reflection
        assert_eq!(dom.reflected_content_editable(div), "inherit");
        dom.set_reflected_content_editable(div, "true").unwrap();
        assert_eq!(dom.get_attribute(div, "contenteditable"), Some("true"));
        assert_eq!(dom.reflected_content_editable(div), "true");
        dom.set_reflected_content_editable(div, "PLAINTEXT-ONLY")
            .unwrap();
        assert_eq!(
            dom.get_attribute(div, "contenteditable"),
            Some("plaintext-only")
        );
        assert_eq!(dom.reflected_content_editable(div), "plaintext-only");
        dom.set_reflected_content_editable(div, "false").unwrap();
        assert_eq!(dom.reflected_content_editable(div), "false");
        // unrecognised setter values throw (SyntaxError) w/o mutation
        assert!(dom.set_reflected_content_editable(div, "bogus").is_err());
        assert_eq!(dom.get_attribute(div, "contenteditable"), Some("false"));
        dom.set_reflected_content_editable(div, "inherit").unwrap();
        assert!(!dom.has_attribute(div, "contenteditable"));
        dom.set_attribute(div, "contenteditable", "plaintext-only")
            .unwrap();
        assert_eq!(dom.reflected_content_editable(div), "plaintext-only");
        dom.set_attribute(div, "contenteditable", "").unwrap();
        assert_eq!(dom.reflected_content_editable(div), "true");
        dom.set_attribute(div, "contenteditable", "bogus").unwrap();
        assert_eq!(dom.reflected_content_editable(div), "inherit");
        // inert boolean reflection
        assert!(!dom.reflected_inert(div));
        dom.set_reflected_inert(div, true).unwrap();
        assert!(dom.reflected_inert(div));
        // popover enumerated reflection: absent "", empty value
        // defaults to auto, invalid values to manual
        assert_eq!(dom.reflected_popover(div), "");
        dom.set_attribute(div, "popover", "").unwrap();
        assert_eq!(dom.reflected_popover(div), "auto");
        dom.set_reflected_popover(div, "MANUAL").unwrap();
        // setter propagates the value exactly (no lower-casing)
        assert_eq!(dom.get_attribute(div, "popover"), Some("MANUAL"));
        assert_eq!(dom.reflected_popover(div), "manual");
        dom.set_attribute(div, "popover", "bogus").unwrap();
        assert_eq!(dom.reflected_popover(div), "manual");
        dom.set_attribute(div, "popover", "hint").unwrap();
        assert_eq!(dom.reflected_popover(div), "hint");
    }

    #[test]
    fn test_document_type_surface() {
        let mut dom = Dom::new();
        assert_eq!(dom.document_type(), None);
        let dt = dom.create_document_type("html", "-//W3C//DTD HTML 4.01//EN", "sys.dtd");
        dom.append_child(dom.root, dt).unwrap();
        assert_eq!(
            dom.document_type(),
            Some((
                "html".to_string(),
                "-//W3C//DTD HTML 4.01//EN".to_string(),
                "sys.dtd".to_string()
            ))
        );
    }

    #[test]
    fn test_insert_before_replace_child_and_clone_node() {
        let mut dom = Dom::new();
        let parent = dom.create_element("div");
        let a = dom.create_element("a");
        let b = dom.create_element("b");
        let c = dom.create_element("c");
        dom.append_child(dom.root, parent).unwrap();
        dom.append_child(parent, a).unwrap();
        dom.append_child(parent, c).unwrap();
        dom.insert_before(parent, b, Some(c)).unwrap();
        assert_eq!(dom.get_children(parent).unwrap(), vec![a, b, c]);

        let d = dom.create_element("d");
        dom.set_attribute(d, "id", "replaced").unwrap();
        let old = dom.replace_child(parent, d, b).unwrap();
        assert_eq!(old, b);
        assert_eq!(dom.get_parent(b), None);
        assert_eq!(dom.get_children(parent).unwrap(), vec![a, d, c]);

        // Cyclic insertion fails cleanly.
        assert!(dom.insert_before(d, parent, None).is_err());

        // Deep clone of a 2,000-node chain is stack-safe.
        let deep_root = dom.create_element("section");
        let mut cur = deep_root;
        for _ in 0..2000 {
            let next = dom.create_element("span");
            dom.append_child(cur, next).unwrap();
            cur = next;
        }
        let cloned = dom.clone_node(deep_root, true).unwrap();
        assert_ne!(cloned, deep_root);
        assert_eq!(dom.descendants_by_tag(cloned, "span").len(), 2000);
    }

    #[test]
    fn test_inert_script_survives_clone_node() {
        let mut dom = Dom::new();
        let script = dom.create_element("script");
        assert!(!dom.is_script_inert(script));
        dom.mark_script_inert(script);
        assert!(dom.is_script_inert(script));

        let shallow = dom.clone_node(script, false).unwrap();
        assert!(dom.is_script_inert(shallow));

        let wrapper = dom.create_element("div");
        dom.append_child(wrapper, script).unwrap();
        let deep = dom.clone_node(wrapper, true).unwrap();
        let cloned_scripts = dom.descendants_by_tag(deep, "script");
        assert_eq!(cloned_scripts.len(), 1);
        assert!(dom.is_script_inert(cloned_scripts[0]));
    }

    #[test]
    fn test_element_namespaces_and_clone() {
        let mut dom = Dom::new();
        let div = dom.create_element("div");
        assert_eq!(dom.get_namespace(div), Some(Namespace::Html));
        assert!(Namespace::Html.is_html());
        assert_eq!(Namespace::Svg.uri(), "http://www.w3.org/2000/svg");
        assert_eq!(
            Namespace::Mathml.uri(),
            "http://www.w3.org/1998/Math/MathML"
        );
        assert!(!Namespace::Svg.is_html());

        let circle = dom.create_element_ns("circle", Namespace::Svg);
        assert_eq!(dom.get_namespace(circle), Some(Namespace::Svg));
        let mi = dom.create_element_ns("mi", Namespace::Mathml);
        assert_eq!(dom.get_namespace(mi), Some(Namespace::Mathml));
        let text = dom.create_text("x");
        assert_eq!(dom.get_namespace(text), None);
        assert_eq!(dom.get_namespace(usize::MAX), None);

        // Cloning preserves the namespace.
        let cloned = dom.clone_node(circle, false).unwrap();
        assert_eq!(dom.get_namespace(cloned), Some(Namespace::Svg));
        assert_eq!(dom.get_tag(cloned), Some("circle"));
    }
}
