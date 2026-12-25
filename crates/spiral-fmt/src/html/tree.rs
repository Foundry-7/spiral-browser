//! HTML5 tree builder.
//!
//! Consumes [`Token`]s from the tokeniser and produces a
//! [`spiral_dom::Dom`]. The builder is a small insertion-mode
//! machine: it tracks the stack of open elements, auto-inserts
//! the implicit `<html><head><body>` wrappers, and recovers
//! from the most common parse errors.
//!
//! The insertion mode set follows WHATWG HTML §13.2.6.4:
//! - `Initial`, `BeforeHtml`, `BeforeHead`, `InHead`,
//!   `InHeadNoscript`, `AfterHead`, `InBody`, `InTable`,
//!   `InCaption`, `InColumnGroup`, `InTableBody`, `InRow`,
//!   `InCell`, `InSelect`, `InSelectInTable`, `InTemplate`,
//!   `AfterBody`, `AfterAfterBody`, `InFrameset`,
//!   `AfterFrameset`, `AfterAfterFrameset`, plus foreign content
//!   (SVG/MathML) handling layered over the current mode.
//!
//! Named gaps (documented, not silently approximated): the
//! `Text` insertion mode is represented by the `rawtext_depth`
//! counter rather than a mode stack entry — for the tokens this
//! builder accepts (characters, the matching end tag, EOF) the
//! observable DOM result is the same. `InTableText` pending
//! character buffering is approximated by the in-table character
//! arms (whitespace stays in the table, other text fosters).
#![allow(clippy::needless_return)]
#![allow(clippy::collapsible_if)]

use crate::cursor::Position;
use crate::error::FormatError;
use crate::html::tokeniser::Mode;
use crate::token::{DoctypeMode, Token};

/// Insertion mode the tree builder is currently in. Per WHATWG
/// HTML §12.2.4.1 the parser transitions between these states as
/// it consumes tokens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InsertionMode {
    /// Document is empty; the next token starts the parse.
    Initial,
    /// Waiting for `<html>`.
    BeforeHtml,
    /// Waiting for `<head>` (which is auto-created if the first
    /// thing we see isn't head-only).
    BeforeHead,
    /// Inside `<head>`; head-only tags are handled here.
    InHead,
    /// Packet 2.1.3 — inside `<head><noscript>`. Per WHATWG
    /// §4.6.7 with scripting off, the children of `<noscript>`
    /// in `<head>` are parsed as regular HTML, but the
    /// open-elements stack still has `<noscript>` on top of
    /// `<head>`. We mirror the `InBody` rules for this mode
    /// (so `<p>`, `<a>`, etc. become children of `<noscript>`)
    /// and restore `InHead` on the matching `</noscript>`.
    InHeadNoscript,
    /// Between `<head>` and `<body>`.
    AfterHead,
    /// Inside `<body>`; the main mode for body content.
    InBody,
    /// After `</body>`, before EOF.
    AfterBody,
    /// After `</html>`, waiting for EOF.
    AfterAfterBody,
    /// Packet 2.8.3 — foster parenting. Active when the stack of
    /// open elements has a `table` in it and the current node is
    /// that `table` or one of its table descendants.
    InTable,
    /// Inside a `caption`, whose content parses as in a body.
    InCaption,
    /// Inside a `colgroup`, which holds only `col` elements.
    InColumnGroup,
    /// Packet 2.8.3 — active when the current node is a `tbody`,
    /// `thead`, or `tfoot`.
    InTableBody,
    /// Packet 2.8.3 — active when the current node is a `tr`.
    InRow,
    /// Packet 2.8.3 — active when the current node is a `td` or
    /// `th`.
    InCell,
    /// Packet 2.8.3 — active when the current node is a `select`
    /// or one of its descendants. Per spec, `<select>` is one of
    /// the few elements that ALSO trigger foster parenting (in
    /// reverse — non-`<option>`/`<optgroup>` content is kicked
    /// out of the select).
    InSelect,
    /// Inside a `<template>` element, before a start tag has
    /// delegated the content to another insertion mode. Per
    /// WHATWG HTML §13.2.6.4 ("in template" insertion mode):
    /// table-context start tags switch the mode to the matching
    /// table mode and are reprocessed, a nested `<template>`
    /// opens a nested contents fragment, and any other start
    /// tag is reprocessed in `InBody`. Content nodes are
    /// appended to the template's contents `DocumentFragment`,
    /// never to the template element itself (WHATWG HTML
    /// §4.12.3).
    InTemplate,
    /// Inside a `<select>` that is inside a table (WHATWG HTML
    /// "in select in table"): table-structure tokens close the
    /// select and are reprocessed in the table.
    InSelectInTable,
    /// Inside a `<frameset>` document: only `frameset`/`frame`/
    /// `noframes` structure (and whitespace text) is accepted.
    InFrameset,
    /// After a top-level `</frameset>`.
    AfterFrameset,
    /// After `</html>` in a frameset document.
    AfterAfterFrameset,
}

/// Represents an entry in the list of active formatting elements.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ActiveElement {
    /// A normal DOM node tracked for formatting.
    Element(spiral_dom::NodeId),
    /// A marker boundary (e.g. from table cells or buttons).
    Marker,
}

/// A tree builder that consumes tokens and produces a DOM.
pub(crate) struct TreeBuilder {
    /// The DOM being built. The root (NodeId 0) is always the
    /// document node.
    dom: spiral_dom::Dom,
    /// Stack of open elements. The top of the stack is the
    /// "current" element (the one that receives the next text
    /// or child element).
    stack: Vec<spiral_dom::NodeId>,
    /// List of active formatting elements (AFE).
    active_formatting_elements: Vec<ActiveElement>,
    /// Current insertion mode.
    mode: InsertionMode,
    /// Whether the implicit `<html>` has been created.
    html_created: bool,
    /// Whether the implicit `<head>` has been created.
    head_created: bool,
    /// Whether the implicit `<body>` has been created.
    body_created: bool,
    /// Depth of open raw-text / script-data elements. While this
    /// is non-zero, character tokens are appended to the
    /// current top of the stack regardless of insertion mode.
    /// This is what stops `InHead` from stealing the body of a
    /// `<title>` (or `<script>`, etc.) and re-parenting it
    /// inside `<body>`.
    rawtext_depth: u32,
    /// Mode derived from the document's DOCTYPE per §13.2.2.5.
    /// Defaults to `Quirks` (the absence of a DOCTYPE is the
    /// most common case on the modern web and yields quirks).
    doctype_mode: DoctypeMode,
    /// When [`Self::new_for_fragment`] creates a synthetic
    /// context element (e.g. for a `<div>` or `<select>`
    /// context), this records its NodeId so the caller can
    /// extract the fragment nodes from the right place. For
    /// body-context parses this is `None` (the synthetic body
    /// is the context and the fragment lives as direct
    /// children of body).
    fragment_context_id: Option<spiral_dom::NodeId>,
    /// Foster parenting (WHATWG HTML §13.2.6.1): while set, a node
    /// aimed at a table, section or row goes before the table.
    foster: bool,
    /// The frameset-ok flag: set to false by body content that
    /// makes a later `<frameset>` start tag a parse error to be
    /// ignored (WHATWG HTML "in body" frameset rule).
    frameset_ok: bool,
    /// The one open `<form>` element, if any (the form pointer):
    /// a second `<form>` start tag is ignored while one is open.
    form_pointer: Option<spiral_dom::NodeId>,
    /// Set by `<pre>`/`<listing>`: the next character token loses
    /// one leading LF, per the standard's newline-skip rule.
    skip_next_newline: bool,
}

impl TreeBuilder {
    /// Create a new tree builder with an empty DOM and the
    /// `Initial` insertion mode.
    pub(crate) fn new() -> Self {
        Self {
            dom: spiral_dom::Dom::new(),
            stack: Vec::with_capacity(8),
            active_formatting_elements: Vec::new(),
            mode: InsertionMode::Initial,
            html_created: false,
            head_created: false,
            body_created: false,
            rawtext_depth: 0,
            doctype_mode: DoctypeMode::Quirks,
            fragment_context_id: None,
            foster: false,
            frameset_ok: true,
            form_pointer: None,
            skip_next_newline: false,
        }
    }

    /// Create a tree builder pre-configured for the WHATWG HTML
    /// §12.4 fragment parsing algorithm.
    ///
    /// `context_tag` is the lowercased tag name of the context
    /// element (the element inside which the fragment is being
    /// parsed). It determines:
    ///
    /// 1. The insertion mode the parser starts in.
    /// 2. Whether the tokenizer's rawtext depth is bumped (for
    ///    `title` / `textarea` / `style` / `script` / etc.).
    ///
    /// The builder pre-creates `<html><head><body>` wrappers,
    /// pushes a synthetic copy of the context element onto the
    /// stack (unless the context IS `<body>`, in which case we
    /// reuse the body we just created), and sets the insertion
    /// mode per the spec table. Subsequent token feeds go
    /// through the regular insertion-mode machine.
    pub(crate) fn new_for_fragment(context_tag: &str) -> Self {
        let mut builder = Self {
            dom: spiral_dom::Dom::new(),
            stack: Vec::with_capacity(8),
            active_formatting_elements: Vec::new(),
            mode: InsertionMode::Initial,
            html_created: false,
            head_created: false,
            body_created: false,
            rawtext_depth: 0,
            doctype_mode: DoctypeMode::Quirks,
            fragment_context_id: None,
            foster: false,
            frameset_ok: true,
            form_pointer: None,
            skip_next_newline: false,
        };

        // Step 4-6 of §12.4: create <html>, push <head>, push <body>.
        // These never exist in the source; they exist solely to give
        // the insertion-mode machine a legal open-elements stack to
        // walk.
        let _ = builder.create_html();
        let _ = builder.create_head();
        let _ = builder.create_body();

        // Step 7-8: handle the context element.
        if context_tag == "body" {
            // The synthetic body IS the context. Push it onto the
            // stack so `flush_implicit` and the token handlers see
            // it as the current element.
            let body_id = builder
                .stack
                .iter()
                .rev()
                .find(|&&id| builder.dom.get_tag(id) == Some("body"))
                .copied();
            if let Some(body_id) = body_id {
                builder.stack.push(body_id);
            }
            builder.mode = InsertionMode::InBody;
        } else {
            // Push a synthetic copy of the context element onto the
            // stack. The parser appends fragment content as children
            // of this element.
            let ctx_id = builder.dom.create_element(context_tag);
            let body_id = builder
                .stack
                .iter()
                .rev()
                .find(|&&id| builder.dom.get_tag(id) == Some("body"))
                .copied();
            if let Some(body_id) = body_id {
                builder
                    .dom
                    .append_child(body_id, ctx_id)
                    .expect("append context element");
            }
            builder.stack.push(ctx_id);
            if context_tag == "template" {
                // Template context (§12.4 with a template context
                // element): the synthetic template owns a contents
                // DocumentFragment, and the fragment algorithm's
                // result nodes are that fragment's children. The
                // marker mirrors a parsed `<template>` start tag so
                // a stray `</template>` in the source clears the
                // same formatting state.
                let frag_id = builder.dom.create_document_fragment_with_host(ctx_id);
                builder.fragment_context_id = Some(frag_id);
                builder
                    .active_formatting_elements
                    .push(ActiveElement::Marker);
                builder.mode = InsertionMode::InTemplate;
            } else {
                builder.fragment_context_id = Some(ctx_id);
                builder.mode = context_to_mode(context_tag);
            }

            // Step 8 / 9: rawtext-style context elements bump the
            // rawtext depth so the parser keeps appending text to
            // the context element regardless of the next token.
            if is_rawtext_context(context_tag) {
                builder.rawtext_depth += 1;
            }
        }

        builder
    }

    /// Consume the builder and return the constructed DOM, after
    /// the fragment parse finished. Differs from [`Self::finish`]
    /// only in that the synthetic `<html><head><body>` wrappers
    /// are kept intact so the caller can extract the fragment
    /// nodes from the body element.
    pub(crate) fn finish_for_fragment(mut self) -> spiral_dom::Dom {
        let _ = self.flush_implicit();
        self.dom
    }

    /// The NodeId of the synthetic context element that
    /// [`Self::new_for_fragment`] pushed onto the open-elements
    /// stack. Returns `None` for body-context parses (the
    /// synthetic body IS the context, no extra element is
    /// created).
    pub(crate) fn fragment_context_id(&self) -> Option<spiral_dom::NodeId> {
        self.fragment_context_id
    }

    /// Feed a token to the builder.
    ///
    /// `tokeniser` is used only for `(line, col)` reporting on
    /// error; passing it in avoids duplicating position state on
    /// the builder.
    pub(crate) fn feed(
        &mut self,
        token: &Token,
        tokeniser: &mut super::tokeniser::Tokeniser<'_>,
    ) -> Result<(), FormatError> {
        match token {
            Token::Eof => {
                // Ensure the implicit wrappers are flushed so the
                // final DOM has `<html><head><body>`.
                self.flush_implicit()?;
                self.mode = InsertionMode::AfterAfterBody;
                Ok(())
            }
            Token::Doctype {
                name,
                public_id,
                system_id,
                mode,
                position,
            } => self.handle_doctype(
                name.as_deref(),
                public_id.as_deref(),
                system_id.as_deref(),
                *mode,
                *position,
            ),
            Token::StartTag {
                name,
                attributes,
                self_closing,
                position,
            } => {
                self.skip_next_newline = false;
                // `rawtext_depth` is incremented by
                // `enter_rawtext` only when the handler below
                // actually inserts an HTML rawtext/RCDATA/script
                // element, never for foreign-content elements or
                // tags ignored by the current insertion mode.
                self.handle_start_tag(name, attributes, *position, tokeniser, *self_closing)
            }
            Token::EndTag { name, position } => {
                self.skip_next_newline = false;
                if is_rawtext_element(name) && self.rawtext_depth > 0 {
                    self.rawtext_depth -= 1;
                }
                self.handle_end_tag(name, *position, tokeniser)
            }
            Token::Character(text) => {
                if self.skip_next_newline {
                    self.skip_next_newline = false;
                    if let Some(rest) = text.strip_prefix('\n') {
                        if rest.is_empty() {
                            return Ok(());
                        }
                        return self.handle_character(rest, tokeniser);
                    }
                }
                self.handle_character(text, tokeniser)
            }
            Token::Comment { text, position } => {
                self.skip_next_newline = false;
                self.handle_comment(text, *position, tokeniser)
            }
            Token::Cdata(text) => {
                self.skip_next_newline = false;
                self.handle_cdata(text, tokeniser)
            }
        }
    }

    /// Consume the builder and return the constructed DOM.
    pub(crate) fn finish(mut self) -> spiral_dom::Dom {
        // Drop any unclosed elements; the DOM is whatever the
        // stack produced. This matches the lenient behaviour of
        // browsers on truncated input.
        let _ = self.flush_implicit();
        self.dom
    }

    // ------------------------------------------------------------
    // Token handlers
    // ------------------------------------------------------------

    /// Append a comment node at the location the current
    /// insertion mode prescribes (WHATWG HTML §13.2.6.4 comment
    /// rules): before `<html>` the comment belongs to the
    /// document, in `AfterBody` to the `<html>` element, in
    /// `AfterAfterBody` back to the document, and everywhere else
    /// to the current node.
    fn handle_comment(
        &mut self,
        text: &str,
        _position: Position,
        _tokeniser: &super::tokeniser::Tokeniser<'_>,
    ) -> Result<(), FormatError> {
        let comment_id = self.dom.create_comment(text);
        let parent = match self.mode {
            InsertionMode::Initial | InsertionMode::BeforeHtml => self.dom.root,
            InsertionMode::AfterBody => self.stack.first().copied().unwrap_or(self.dom.root),
            InsertionMode::AfterAfterBody | InsertionMode::AfterAfterFrameset => self.dom.root,
            _ => self.current(),
        };
        self.insert_node(parent, comment_id)
    }

    /// A CDATA section: text inside foreign content, a bogus
    /// comment (`[CDATA[...]]`) everywhere else.
    fn handle_cdata(
        &mut self,
        text: &str,
        tokeniser: &super::tokeniser::Tokeniser<'_>,
    ) -> Result<(), FormatError> {
        if self.foreign_namespace().is_some() {
            self.append_text_to_current(text, tokeniser)
        } else {
            let comment = format!("[CDATA[{text}]]");
            self.handle_comment(&comment, Position::start(), tokeniser)
        }
    }

    fn handle_doctype(
        &mut self,
        name: Option<&str>,
        public_id: Option<&str>,
        system_id: Option<&str>,
        mode: DoctypeMode,
        _position: Position,
    ) -> Result<(), FormatError> {
        // Per WHATWG HTML §13.2.2.6.1 "in body" — but the actual
        // rules for a DOCTYPE token are simpler: §13.2.2.6.1
        // covers the InBody case (parse error, ignore) and
        // §13.2.2.6.0 ("Initial") covers the first-token case.
        // In the Initial insertion mode the parser records the
        // quirks-mode flag derived from the DOCTYPE and then
        // switches to the BeforeHtml insertion mode. We treat
        // both `Initial` and `BeforeHtml` as legitimate "this
        // DOCTYPE is the document's DOCTYPE" positions; a
        // DOCTYPE seen in any other insertion mode is a parse
        // error per the spec and must NOT change the document's
        // quirks mode.
        if matches!(
            self.mode,
            InsertionMode::Initial | InsertionMode::BeforeHtml
        ) {
            // Both `NoQuirks` and `LimitedQuirks` map to
            // `quirks_mode == false` on the DOM. The distinction
            // is preserved on the builder for future packets
            // (e.g. 2.1.4 template content) that need it.
            self.doctype_mode = mode;
            self.dom.set_quirks_mode(mode.is_quirks());
            // Record the DOCTYPE as a DocumentType node linked to
            // the document. Only the first DOCTYPE in a valid
            // position becomes the document's DOCTYPE node.
            if self.dom.doctype_id().is_none() {
                let doctype_id = self.dom.create_document_type(
                    name.unwrap_or(""),
                    public_id.unwrap_or(""),
                    system_id.unwrap_or(""),
                );
                self.dom
                    .append_child(self.dom.root, doctype_id)
                    .map_err(|e| FormatError::html_tree(0, 0, e.to_string()))?;
            }
            // Per §13.2.2.6.0 step 4: "Switch to the before html
            // insertion mode" after consuming the DOCTYPE.
            self.mode = InsertionMode::BeforeHtml;
        }
        Ok(())
    }

    fn handle_start_tag(
        &mut self,
        name: &str,
        attributes: &Vec<crate::token::Attribute>,
        position: Position,
        tokeniser: &mut super::tokeniser::Tokeniser<'_>,
        self_closing: bool,
    ) -> Result<(), FormatError> {
        let lower = name.to_ascii_lowercase();
        // Foreign content (WHATWG HTML §13.2.6.5): while the
        // adjusted current node is in SVG/MathML (and not at an
        // HTML/MathML text integration point for this token),
        // start tags are foreign elements, except the breakout
        // list, which pops out of foreign content and is then
        // reprocessed by the insertion-mode rules below.
        if let Some(ns) = self.foreign_namespace() {
            if self.at_html_integration_point(&lower) {
                // Fall through to the mode rules; insertion still
                // lands inside the integration-point element.
            } else if is_foreign_breakout(&lower, attributes) {
                while self.foreign_namespace().is_some() && !self.at_html_integration_point(&lower)
                {
                    self.stack.pop();
                }
            } else {
                return self.handle_foreign_start_tag(
                    &lower,
                    attributes,
                    position,
                    tokeniser,
                    self_closing,
                    ns,
                );
            }
        }
        match self.mode {
            InsertionMode::Initial => {
                // Anything other than whitespace / comment / doctype
                // is a parse error; we recover by jumping to
                // BeforeHtml and re-processing.
                self.mode = InsertionMode::BeforeHtml;
                return self.handle_start_tag(name, attributes, position, tokeniser, self_closing);
            }
            InsertionMode::BeforeHtml => {
                if lower == "html" {
                    self.create_html()?;
                    self.apply_attributes_to_current(attributes, position, tokeniser)?;
                    self.mode = InsertionMode::BeforeHead;
                    return Ok(());
                }
                // Anything else: auto-create `<html>` and retry.
                self.create_html()?;
                self.mode = InsertionMode::BeforeHead;
                return self.handle_start_tag(name, attributes, position, tokeniser, self_closing);
            }
            InsertionMode::BeforeHead => {
                if lower == "head" {
                    self.create_head()?;
                    self.apply_attributes_to_current(attributes, position, tokeniser)?;
                    self.mode = InsertionMode::InHead;
                    return Ok(());
                }
                if lower == "html" {
                    // Processed by the "in body" rules: merge any
                    // attributes not already present on `<html>`.
                    self.merge_attributes_onto("html", attributes)?;
                    return Ok(());
                }
                // Auto-create head and retry.
                self.create_head()?;
                self.mode = InsertionMode::InHead;
                return self.handle_start_tag(name, attributes, position, tokeniser, self_closing);
            }
            InsertionMode::InHead => {
                match lower.as_str() {
                    "head" => return Ok(()),
                    "html" => {
                        self.merge_attributes_onto("html", attributes)?;
                        return Ok(());
                    }
                    "template" => {
                        return self.create_template_element(attributes, position, tokeniser);
                    }
                    "base" | "basefont" | "bgsound" | "link" | "meta" | "title" | "style"
                    | "script" | "noframes" | "noscript" => {
                        return self.insert_head_element(&lower, attributes, position, tokeniser);
                    }
                    "body" => {
                        // Close head implicitly; transition to InBody.
                        self.close_head_element();
                        self.mode = InsertionMode::InBody;
                        return self.handle_start_tag(
                            name,
                            attributes,
                            position,
                            tokeniser,
                            self_closing,
                        );
                    }
                    _ => {
                        // Packet 2.1.3: if the stack top is a
                        // `<noscript>` (i.e. we are inside
                        // `<head><noscript>...</noscript>`), keep
                        // head+noscript on the stack and switch
                        // to the `InHeadNoscript` pseudo-mode.
                        // Its arms mirror the `InBody` rules, so
                        // children parse as regular HTML but
                        // become children of `<noscript>`. On
                        // `</noscript>` we restore `InHead`.
                        if self
                            .stack
                            .last()
                            .map(|&id| self.dom.get_tag(id) == Some("noscript"))
                            .unwrap_or(false)
                        {
                            self.mode = InsertionMode::InHeadNoscript;
                            return self.handle_start_tag(
                                name,
                                attributes,
                                position,
                                tokeniser,
                                self_closing,
                            );
                        }
                        // Anything else: close head, transition to body.
                        self.close_head_element();
                        self.create_body()?;
                        self.mode = InsertionMode::InBody;
                        return self.handle_start_tag(
                            name,
                            attributes,
                            position,
                            tokeniser,
                            self_closing,
                        );
                    }
                }
            }
            InsertionMode::AfterHead => {
                if lower == "body" {
                    self.create_body()?;
                    self.apply_attributes_to_current(attributes, position, tokeniser)?;
                    self.mode = InsertionMode::InBody;
                    return Ok(());
                }
                if lower == "html" {
                    self.merge_attributes_onto("html", attributes)?;
                    return Ok(());
                }
                if lower == "head" {
                    return Ok(());
                }
                if lower == "frameset" {
                    // A frameset document has no `<body>`; the
                    // frameset element replaces it.
                    self.create_element("frameset")?;
                    self.apply_attributes_to_current(attributes, position, tokeniser)?;
                    self.mode = InsertionMode::InFrameset;
                    return Ok(());
                }
                if matches!(
                    lower.as_str(),
                    "base"
                        | "basefont"
                        | "bgsound"
                        | "link"
                        | "meta"
                        | "noframes"
                        | "script"
                        | "style"
                        | "title"
                        | "template"
                ) {
                    // Process by the "in head" rules: push the head
                    // element back onto the stack for this token,
                    // then remove it again.
                    let head_id = self
                        .stack
                        .first()
                        .copied()
                        .and_then(|html_id| self.dom.get_children(html_id))
                        .and_then(|children| {
                            children
                                .into_iter()
                                .find(|&id| self.dom.get_tag(id) == Some("head"))
                        });
                    if let Some(head_id) = head_id {
                        self.stack.push(head_id);
                        let result = if lower == "template" {
                            self.create_template_element(attributes, position, tokeniser)
                        } else {
                            self.insert_head_element(&lower, attributes, position, tokeniser)
                        };
                        if let Some(pos) = self.stack.iter().position(|&id| id == head_id) {
                            self.stack.remove(pos);
                        }
                        return result;
                    }
                }
                // Auto-create body and retry.
                self.create_body()?;
                self.mode = InsertionMode::InBody;
                return self.handle_start_tag(name, attributes, position, tokeniser, self_closing);
            }
            InsertionMode::InBody | InsertionMode::InHeadNoscript => {
                // `<image>` is treated as `<img>` in body content
                // (in foreign content it is a genuine SVG element,
                // handled by the foreign intercept above).
                let lower = if lower == "image" {
                    "img".to_string()
                } else {
                    lower
                };

                if lower == "html" {
                    self.merge_attributes_onto("html", attributes)?;
                    return Ok(());
                }

                if lower == "body" {
                    if self.mode == InsertionMode::InHeadNoscript {
                        // Close the noscript and head elements, then
                        // process the token as ordinary body content.
                        self.pop_until(|tag| tag == "head");
                        self.close_head_element();
                        self.mode = InsertionMode::InBody;
                    }
                    if self.body_created || self.stack_contains("body") {
                        // A second `<body>`: merge only the
                        // attributes not already present, and do
                        // not create a nested body element.
                        self.merge_attributes_onto("body", attributes)?;
                    } else {
                        self.create_body()?;
                        self.apply_attributes_to_current(attributes, position, tokeniser)?;
                    }
                    return Ok(());
                }

                if lower == "frameset" {
                    if !self.frameset_ok {
                        return Ok(());
                    }
                    // Replace the body element (if any) with the
                    // frameset, per the "in body" frameset rule.
                    if let Some(body_id) = self
                        .stack
                        .iter()
                        .rev()
                        .find(|&&id| self.dom.get_tag(id) == Some("body"))
                        .copied()
                    {
                        if let Some(parent) = self.dom.get_parent(body_id) {
                            let _ = self.dom.remove_child(parent, body_id);
                        }
                    }
                    while let Some(&top) = self.stack.last() {
                        if self.dom.get_tag(top) == Some("html") {
                            break;
                        }
                        self.stack.pop();
                    }
                    self.create_element("frameset")?;
                    self.apply_attributes_to_current(attributes, position, tokeniser)?;
                    self.mode = InsertionMode::InFrameset;
                    return Ok(());
                }

                // Head-content elements seen in body are processed
                // by the "in head" rules.
                if matches!(
                    lower.as_str(),
                    "base"
                        | "basefont"
                        | "bgsound"
                        | "link"
                        | "meta"
                        | "noframes"
                        | "script"
                        | "style"
                        | "title"
                ) {
                    return self.insert_head_element(&lower, attributes, position, tokeniser);
                }

                // `<noscript>` in body: with scripting on, the
                // tokeniser switches to rawtext and the children
                // are opaque text; the tree builder drives the
                // switch (the tokeniser cannot see the mode).
                if lower == "noscript" && self.mode == InsertionMode::InBody {
                    self.reconstruct_active_formatting_elements()?;
                    let _id = self.create_element("noscript")?;
                    self.apply_attributes_to_current(attributes, position, tokeniser)?;
                    tokeniser.enter_raw_mode(Mode::Rawtext, "noscript");
                    self.rawtext_depth += 1;
                    return Ok(());
                }

                if lower == "template" {
                    return self.create_template_element(attributes, position, tokeniser);
                }

                // Foreign-content roots: `<svg>`/`<math>` insert a
                // foreign element (honouring the self-closing flag).
                if lower == "svg" || lower == "math" {
                    let ns = if lower == "svg" {
                        spiral_dom::Namespace::Svg
                    } else {
                        spiral_dom::Namespace::Mathml
                    };
                    self.reconstruct_active_formatting_elements()?;
                    self.create_element_ns(&lower, ns)?;
                    self.apply_attributes_adjusted(ns, attributes, position, tokeniser)?;
                    self.frameset_ok = false;
                    if self_closing {
                        self.stack.pop();
                    }
                    return Ok(());
                }

                if lower == "button" {
                    if self.node_in_scope_by_tag("button", &["button"]) {
                        // Close the open button (implied end tags,
                        // then pop through it). The end-tag arm
                        // does exactly this.
                        self.handle_end_tag("button", position, tokeniser)?;
                    }
                    self.reconstruct_active_formatting_elements()?;
                    let _id = self.create_element("button")?;
                    self.apply_attributes_to_current(attributes, position, tokeniser)?;
                    // No active-formatting marker is inserted for
                    // `<button>`: the standard's marker list
                    // (applet, object, marquee, template, td, th,
                    // caption) does not include it, and a marker
                    // here would wrongly hide outer formatting
                    // elements from the adoption agency algorithm
                    // (`<b><button>foo</b>bar` must move the button
                    // out of the `<b>`).
                    return Ok(());
                }

                if lower == "table" {
                    if self.doctype_mode != DoctypeMode::Quirks {
                        self.close_paragraph();
                    }
                    self.reconstruct_active_formatting_elements()?;
                    let _id = self.create_element("table")?;
                    self.apply_attributes_to_current(attributes, position, tokeniser)?;
                    self.frameset_ok = false;
                    self.mode = InsertionMode::InTable;
                    return Ok(());
                }

                if lower == "select" {
                    if self.in_scope("select", &[]) {
                        // A nested `<select>`: pop the open one and
                        // ignore the token.
                        self.pop_through(&["select"]);
                        return Ok(());
                    }
                    self.reconstruct_active_formatting_elements()?;
                    let _id = self.create_element("select")?;
                    self.apply_attributes_to_current(attributes, position, tokeniser)?;
                    self.frameset_ok = false;
                    self.mode = if self.stack_contains("table") {
                        InsertionMode::InSelectInTable
                    } else {
                        InsertionMode::InSelect
                    };
                    return Ok(());
                }

                if matches!(lower.as_str(), "h1" | "h2" | "h3" | "h4" | "h5" | "h6") {
                    self.close_paragraph();
                    if self.current_is(&["h1", "h2", "h3", "h4", "h5", "h6"]) {
                        self.stack.pop();
                    }
                    self.create_element(&lower)?;
                    self.apply_attributes_to_current(attributes, position, tokeniser)?;
                    return Ok(());
                }

                if lower == "pre" || lower == "listing" {
                    self.close_paragraph();
                    self.create_element(&lower)?;
                    self.apply_attributes_to_current(attributes, position, tokeniser)?;
                    self.skip_next_newline = true;
                    self.frameset_ok = false;
                    return Ok(());
                }

                if lower == "form" {
                    if self.form_pointer.is_some() && !self.stack_contains("template") {
                        return Ok(());
                    }
                    self.close_paragraph();
                    let id = self.create_element("form")?;
                    self.apply_attributes_to_current(attributes, position, tokeniser)?;
                    // A form inside a `<template>` must not replace
                    // an outer form pointer (mirrors the in-table
                    // form rule below).
                    if !self.stack_contains("template") {
                        self.form_pointer = Some(id);
                    }
                    return Ok(());
                }

                if lower == "li" {
                    self.close_list_item();
                    self.close_paragraph();
                    self.create_element("li")?;
                    self.apply_attributes_to_current(attributes, position, tokeniser)?;
                    return Ok(());
                }

                if lower == "dd" || lower == "dt" {
                    self.close_definition_item();
                    self.close_paragraph();
                    self.create_element(&lower)?;
                    self.apply_attributes_to_current(attributes, position, tokeniser)?;
                    return Ok(());
                }

                if lower == "plaintext" {
                    self.close_paragraph();
                    self.create_element("plaintext")?;
                    self.apply_attributes_to_current(attributes, position, tokeniser)?;
                    self.enter_rawtext(&lower, tokeniser);
                    self.frameset_ok = false;
                    return Ok(());
                }

                if lower == "textarea" {
                    self.close_paragraph();
                    self.create_element("textarea")?;
                    self.apply_attributes_to_current(attributes, position, tokeniser)?;
                    self.enter_rawtext(&lower, tokeniser);
                    self.frameset_ok = false;
                    return Ok(());
                }

                if matches!(lower.as_str(), "xmp" | "iframe" | "noembed") {
                    self.close_paragraph();
                    self.reconstruct_active_formatting_elements()?;
                    self.create_element(&lower)?;
                    self.apply_attributes_to_current(attributes, position, tokeniser)?;
                    self.enter_rawtext(&lower, tokeniser);
                    self.frameset_ok = false;
                    return Ok(());
                }

                if lower == "hr" {
                    self.close_paragraph();
                    self.create_element("hr")?;
                    self.apply_attributes_to_current(attributes, position, tokeniser)?;
                    self.stack.pop();
                    self.frameset_ok = false;
                    return Ok(());
                }

                if lower == "option" {
                    if self.in_scope("select", &[]) {
                        self.generate_implied_end_tags(Some("optgroup"));
                    } else if self.current_is(&["option"]) {
                        self.stack.pop();
                    }
                    self.reconstruct_active_formatting_elements()?;
                    self.create_element("option")?;
                    self.apply_attributes_to_current(attributes, position, tokeniser)?;
                    return Ok(());
                }

                if lower == "optgroup" {
                    if self.in_scope("select", &[]) {
                        self.generate_implied_end_tags(None);
                    } else {
                        if self.current_is(&["option"]) {
                            self.stack.pop();
                        }
                        if self.current_is(&["optgroup"]) {
                            self.stack.pop();
                        }
                    }
                    self.reconstruct_active_formatting_elements()?;
                    self.create_element("optgroup")?;
                    self.apply_attributes_to_current(attributes, position, tokeniser)?;
                    return Ok(());
                }

                if matches!(lower.as_str(), "rb" | "rtc" | "rt" | "rp") {
                    if self.in_scope("ruby", &[]) {
                        // rt/rp keep an open rtc; rb/rtc close any
                        // open annotation elements.
                        let except = if lower == "rt" || lower == "rp" {
                            Some("rtc")
                        } else {
                            None
                        };
                        self.generate_implied_end_tags(except);
                    }
                    self.create_element(&lower)?;
                    self.apply_attributes_to_current(attributes, position, tokeniser)?;
                    return Ok(());
                }

                if lower == "a" {
                    // Close an `<a>` already in the active
                    // formatting elements (adoption agency), then
                    // remove the original element if it survived.
                    // The last `<a>` in the active formatting
                    // elements after the nearest marker, if any.
                    let old_a = {
                        let mut found = None;
                        for entry in self.active_formatting_elements.iter().rev() {
                            match entry {
                                ActiveElement::Marker => break,
                                ActiveElement::Element(id) => {
                                    if self.dom.get_tag(*id) == Some("a") {
                                        found = Some(*id);
                                        break;
                                    }
                                }
                            }
                        }
                        found
                    };
                    if let Some(old_id) = old_a {
                        self.run_adoption_agency_algorithm("a")?;
                        if let Some(pos) = self
                            .active_formatting_elements
                            .iter()
                            .position(|entry| *entry == ActiveElement::Element(old_id))
                        {
                            self.active_formatting_elements.remove(pos);
                        }
                        if let Some(pos) = self.stack.iter().position(|&id| id == old_id) {
                            self.stack.remove(pos);
                        }
                    }
                    self.reconstruct_active_formatting_elements()?;
                    let id = self.create_element("a")?;
                    self.apply_attributes_to_current(attributes, position, tokeniser)?;
                    self.push_active_formatting_element(id);
                    return Ok(());
                }

                if lower == "nobr" {
                    self.reconstruct_active_formatting_elements()?;
                    if self.in_scope("nobr", &["button"]) {
                        self.run_adoption_agency_algorithm("nobr")?;
                        self.reconstruct_active_formatting_elements()?;
                    }
                    let id = self.create_element("nobr")?;
                    self.apply_attributes_to_current(attributes, position, tokeniser)?;
                    self.push_active_formatting_element(id);
                    return Ok(());
                }

                if is_formatting_element(&lower) {
                    self.reconstruct_active_formatting_elements()?;
                    let id = self.create_element(&lower)?;
                    self.apply_attributes_to_current(attributes, position, tokeniser)?;
                    self.push_active_formatting_element(id);
                    return Ok(());
                }

                if matches!(lower.as_str(), "applet" | "marquee" | "object") {
                    self.reconstruct_active_formatting_elements()?;
                    self.create_element(&lower)?;
                    self.apply_attributes_to_current(attributes, position, tokeniser)?;
                    self.active_formatting_elements.push(ActiveElement::Marker);
                    self.frameset_ok = false;
                    return Ok(());
                }

                // Block-level elements (including `<p>` itself):
                // close an open paragraph, then insert. The active
                // formatting elements are NOT reconstructed here —
                // reconstruction happens at the next text or inline
                // element, inside the new block.
                if is_block_level(&lower) {
                    self.close_paragraph();
                    self.create_element(&lower)?;
                    self.apply_attributes_to_current(attributes, position, tokeniser)?;
                    return Ok(());
                }

                if lower == "br" {
                    self.reconstruct_active_formatting_elements()?;
                    self.create_element("br")?;
                    self.apply_attributes_to_current(attributes, position, tokeniser)?;
                    self.stack.pop();
                    self.frameset_ok = false;
                    return Ok(());
                }

                // Table-structure tags outside a table context are
                // ignored in body content.
                if matches!(
                    lower.as_str(),
                    "caption"
                        | "col"
                        | "colgroup"
                        | "frame"
                        | "head"
                        | "tbody"
                        | "td"
                        | "tfoot"
                        | "th"
                        | "thead"
                        | "tr"
                ) {
                    return Ok(());
                }

                if is_void(&lower) {
                    let hidden_input = lower == "input"
                        && attributes.iter().any(|attr| {
                            attr.name.eq_ignore_ascii_case("type")
                                && attr.value.eq_ignore_ascii_case("hidden")
                        });
                    if !matches!(lower.as_str(), "source" | "track") && !hidden_input {
                        self.reconstruct_active_formatting_elements()?;
                    }
                    self.create_element(&lower)?;
                    self.apply_attributes_to_current(attributes, position, tokeniser)?;
                    self.stack.pop();
                    if matches!(
                        lower.as_str(),
                        "area" | "br" | "embed" | "img" | "input" | "keygen" | "wbr"
                    ) && !hidden_input
                    {
                        self.frameset_ok = false;
                    }
                    return Ok(());
                }

                // Any other start tag: reconstruct the active
                // formatting elements, then insert the element.
                self.reconstruct_active_formatting_elements()?;
                self.create_element(&lower)?;
                self.apply_attributes_to_current(attributes, position, tokeniser)?;
                Ok(())
            }
            InsertionMode::AfterBody => {
                if lower == "html" {
                    return Ok(());
                }
                // Parse error: a body-level tag after </body>.
                // Recover by jumping back to InBody and re-processing.
                self.mode = InsertionMode::InBody;
                self.handle_start_tag(name, attributes, position, tokeniser, self_closing)
            }
            InsertionMode::AfterAfterBody => {
                if lower == "html" {
                    return Ok(());
                }
                // Anything else: switch back to "in body" and
                // reprocess the token.
                self.mode = InsertionMode::InBody;
                self.handle_start_tag(name, attributes, position, tokeniser, self_closing)
            }
            // ---- Packet 2.8.3: foster parenting start-tags ----
            InsertionMode::InTable => match lower.as_str() {
                "caption" => {
                    self.clear_stack_to(&["table"]);
                    self.active_formatting_elements.push(ActiveElement::Marker);
                    self.create_element("caption")?;
                    self.apply_attributes_to_current(attributes, position, tokeniser)?;
                    self.mode = InsertionMode::InCaption;
                    Ok(())
                }
                "colgroup" => {
                    self.clear_stack_to(&["table"]);
                    self.create_element("colgroup")?;
                    self.apply_attributes_to_current(attributes, position, tokeniser)?;
                    self.mode = InsertionMode::InColumnGroup;
                    Ok(())
                }
                "col" => {
                    self.clear_stack_to(&["table"]);
                    self.create_element("colgroup")?;
                    self.mode = InsertionMode::InColumnGroup;
                    self.handle_start_tag(name, attributes, position, tokeniser, self_closing)
                }
                "thead" | "tbody" | "tfoot" => {
                    self.clear_stack_to(&["table"]);
                    self.create_element(&lower)?;
                    self.apply_attributes_to_current(attributes, position, tokeniser)?;
                    self.mode = InsertionMode::InTableBody;
                    Ok(())
                }
                "tr" | "td" | "th" => {
                    self.clear_stack_to(&["table"]);
                    self.create_element("tbody")?;
                    self.mode = InsertionMode::InTableBody;
                    self.handle_start_tag(name, attributes, position, tokeniser, self_closing)
                }
                "script" | "style" => {
                    self.create_element(&lower)?;
                    self.apply_attributes_to_current(attributes, position, tokeniser)?;
                    self.enter_rawtext(&lower, tokeniser);
                    Ok(())
                }
                "form" => {
                    // Inserted into the table, pointed to by the
                    // form pointer, then popped immediately.
                    if self.form_pointer.is_some() && !self.stack_contains("template") {
                        return Ok(());
                    }
                    let id = self.create_element("form")?;
                    self.apply_attributes_to_current(attributes, position, tokeniser)?;
                    if !self.stack_contains("template") {
                        self.form_pointer = Some(id);
                    }
                    self.stack.pop();
                    Ok(())
                }
                "input" => {
                    // A hidden input is inserted into the table
                    // itself; any other input is foster-parented
                    // like other misplaced content.
                    let hidden = attributes.iter().any(|attr| {
                        attr.name.eq_ignore_ascii_case("type")
                            && attr.value.eq_ignore_ascii_case("hidden")
                    });
                    if hidden {
                        self.create_element("input")?;
                        self.apply_attributes_to_current(attributes, position, tokeniser)?;
                        self.stack.pop();
                        Ok(())
                    } else {
                        self.with_body_rules(true, |builder| {
                            builder.handle_start_tag(
                                name,
                                attributes,
                                position,
                                tokeniser,
                                self_closing,
                            )
                        })
                    }
                }
                "template" => self.create_template_element(attributes, position, tokeniser),
                "table" => {
                    // Closes the open table, then starts again.
                    if !self.in_table_scope(&["table"]) {
                        return Ok(());
                    }
                    self.pop_through(&["table"]);
                    self.reset_insertion_mode();
                    self.handle_start_tag(name, attributes, position, tokeniser, self_closing)
                }
                _ => self.with_body_rules(true, |builder| {
                    builder.handle_start_tag(name, attributes, position, tokeniser, self_closing)
                }),
            },
            InsertionMode::InCaption => match lower.as_str() {
                "caption" | "col" | "colgroup" | "tbody" | "td" | "tfoot" | "th" | "thead"
                | "tr" => {
                    if !self.close_caption() {
                        return Ok(());
                    }
                    self.handle_start_tag(name, attributes, position, tokeniser, self_closing)
                }
                _ => self.with_body_rules(false, |builder| {
                    builder.handle_start_tag(name, attributes, position, tokeniser, self_closing)
                }),
            },
            InsertionMode::InColumnGroup => match lower.as_str() {
                "col" => {
                    self.create_element("col")?;
                    self.apply_attributes_to_current(attributes, position, tokeniser)?;
                    self.stack.pop();
                    Ok(())
                }
                "template" => self.create_template_element(attributes, position, tokeniser),
                _ => {
                    if !self.close_column_group() {
                        return Ok(());
                    }
                    self.handle_start_tag(name, attributes, position, tokeniser, self_closing)
                }
            },
            InsertionMode::InTableBody => match lower.as_str() {
                "tr" => {
                    self.clear_stack_to(&TABLE_SECTIONS);
                    self.create_element("tr")?;
                    self.apply_attributes_to_current(attributes, position, tokeniser)?;
                    self.mode = InsertionMode::InRow;
                    Ok(())
                }
                "td" | "th" => {
                    self.clear_stack_to(&TABLE_SECTIONS);
                    self.create_element("tr")?;
                    self.mode = InsertionMode::InRow;
                    self.handle_start_tag(name, attributes, position, tokeniser, self_closing)
                }
                "caption" | "col" | "colgroup" | "tbody" | "tfoot" | "thead" | "table" => {
                    if !self.close_table_section() {
                        return Ok(());
                    }
                    self.handle_start_tag(name, attributes, position, tokeniser, self_closing)
                }
                _ => self.with_table_rules(|builder| {
                    builder.handle_start_tag(name, attributes, position, tokeniser, self_closing)
                }),
            },
            InsertionMode::InRow => match lower.as_str() {
                "td" | "th" => {
                    self.clear_stack_to(&["tr"]);
                    self.create_element(&lower)?;
                    self.apply_attributes_to_current(attributes, position, tokeniser)?;
                    self.active_formatting_elements.push(ActiveElement::Marker);
                    self.mode = InsertionMode::InCell;
                    Ok(())
                }
                "caption" | "col" | "colgroup" | "tbody" | "tfoot" | "thead" | "tr" | "table" => {
                    if !self.close_row() {
                        return Ok(());
                    }
                    self.handle_start_tag(name, attributes, position, tokeniser, self_closing)
                }
                _ => self.with_table_rules(|builder| {
                    builder.handle_start_tag(name, attributes, position, tokeniser, self_closing)
                }),
            },
            InsertionMode::InCell => match lower.as_str() {
                "caption" | "col" | "colgroup" | "tbody" | "td" | "tfoot" | "th" | "thead"
                | "tr" => {
                    if !self.close_cell() {
                        return Ok(());
                    }
                    self.handle_start_tag(name, attributes, position, tokeniser, self_closing)
                }
                _ => self.with_body_rules(false, |builder| {
                    builder.handle_start_tag(name, attributes, position, tokeniser, self_closing)
                }),
            },
            InsertionMode::InSelect => {
                match lower.as_str() {
                    "html" => {
                        self.merge_attributes_onto("html", attributes)?;
                    }
                    "template" => {
                        self.create_template_element(attributes, position, tokeniser)?;
                    }
                    "option" => {
                        if self.current_is(&["option"]) {
                            self.stack.pop();
                        }
                        let _id = self.create_element("option")?;
                        self.apply_attributes_to_current(attributes, position, tokeniser)?;
                    }
                    "optgroup" => {
                        if self.current_is(&["option"]) {
                            self.stack.pop();
                        }
                        if self.current_is(&["optgroup"]) {
                            self.stack.pop();
                        }
                        let _id = self.create_element("optgroup")?;
                        self.apply_attributes_to_current(attributes, position, tokeniser)?;
                    }
                    "select" => {
                        // Act as a `</select>` end tag.
                        if self.in_scope("select", &[]) {
                            self.pop_through(&["select"]);
                            self.reset_insertion_mode();
                        }
                    }
                    "input" | "keygen" | "textarea" => {
                        // Close the select and reprocess the token
                        // in the parent context.
                        if self.in_scope("select", &[]) {
                            self.pop_through(&["select"]);
                            self.reset_insertion_mode();
                            return self.handle_start_tag(
                                name,
                                attributes,
                                position,
                                tokeniser,
                                self_closing,
                            );
                        }
                    }
                    "hr" => {
                        if self.current_is(&["option"]) {
                            self.stack.pop();
                        }
                        if self.current_is(&["optgroup"]) {
                            self.stack.pop();
                        }
                        self.create_element("hr")?;
                        self.apply_attributes_to_current(attributes, position, tokeniser)?;
                        self.stack.pop();
                    }
                    _ => {
                        // Anything else: parse error, ignore the
                        // token (WHATWG HTML "in select"). The
                        // vendored html5lib fixtures diverge here
                        // (they keep e.g. `<b>` inside the select);
                        // the living standard is followed.
                    }
                }
                Ok(())
            }
            InsertionMode::InSelectInTable => match lower.as_str() {
                "caption" | "table" | "tbody" | "tfoot" | "thead" | "tr" | "td" | "th" => {
                    // Close the select, then reprocess in the table.
                    // Without a select on the stack there is no
                    // progress to make: reprocessing in this mode
                    // would recurse forever, so drop the token.
                    if self.stack_contains("select") {
                        self.pop_through(&["select"]);
                        self.reset_insertion_mode();
                        self.handle_start_tag(name, attributes, position, tokeniser, self_closing)
                    } else {
                        Ok(())
                    }
                }
                _ => {
                    let saved = std::mem::replace(&mut self.mode, InsertionMode::InSelect);
                    let result =
                        self.handle_start_tag(name, attributes, position, tokeniser, self_closing);
                    if self.mode == InsertionMode::InSelect {
                        self.mode = InsertionMode::InSelectInTable;
                    }
                    let _ = saved;
                    result
                }
            },
            InsertionMode::InFrameset => match lower.as_str() {
                "frameset" => {
                    self.create_element("frameset")?;
                    self.apply_attributes_to_current(attributes, position, tokeniser)?;
                    Ok(())
                }
                "frame" => {
                    self.create_element("frame")?;
                    self.apply_attributes_to_current(attributes, position, tokeniser)?;
                    self.stack.pop();
                    Ok(())
                }
                "noframes" => self.insert_head_element("noframes", attributes, position, tokeniser),
                _ => Ok(()),
            },
            InsertionMode::AfterFrameset => match lower.as_str() {
                "html" => {
                    self.merge_attributes_onto("html", attributes)?;
                    Ok(())
                }
                "frameset" => {
                    self.create_element("frameset")?;
                    self.apply_attributes_to_current(attributes, position, tokeniser)?;
                    Ok(())
                }
                "noframes" => self.insert_head_element("noframes", attributes, position, tokeniser),
                _ => Ok(()),
            },
            InsertionMode::AfterAfterFrameset => match lower.as_str() {
                "html" => {
                    self.merge_attributes_onto("html", attributes)?;
                    Ok(())
                }
                "noframes" => self.insert_head_element("noframes", attributes, position, tokeniser),
                _ => Ok(()),
            },
            InsertionMode::InTemplate => {
                // "In template" insertion mode (WHATWG HTML
                // §13.2.6.4): table-context start tags switch to
                // the matching table mode and are reprocessed
                // there (their elements land in the template's
                // contents fragment via the adjusted insertion
                // location); a nested `<template>` opens a nested
                // contents fragment; every other start tag is
                // reprocessed in `InBody`. Switching the mode is
                // permanent for this template, as in the spec's
                // template insertion mode stack: `</template>`
                // resets the mode from the remaining stack.
                match lower.as_str() {
                    "template" => {
                        self.create_template_element(attributes, position, tokeniser)?;
                    }
                    "caption" | "colgroup" | "thead" | "tbody" | "tfoot" | "col" => {
                        self.mode = InsertionMode::InTable;
                        return self.handle_start_tag(
                            name,
                            attributes,
                            position,
                            tokeniser,
                            self_closing,
                        );
                    }
                    "tr" => {
                        self.mode = InsertionMode::InTableBody;
                        return self.handle_start_tag(
                            name,
                            attributes,
                            position,
                            tokeniser,
                            self_closing,
                        );
                    }
                    "td" | "th" => {
                        self.mode = InsertionMode::InRow;
                        return self.handle_start_tag(
                            name,
                            attributes,
                            position,
                            tokeniser,
                            self_closing,
                        );
                    }
                    _ => {
                        self.mode = InsertionMode::InBody;
                        return self.handle_start_tag(
                            name,
                            attributes,
                            position,
                            tokeniser,
                            self_closing,
                        );
                    }
                }
                Ok(())
            }
        }
    }

    fn handle_end_tag(
        &mut self,
        name: &str,
        _position: Position,
        tokeniser: &mut super::tokeniser::Tokeniser<'_>,
    ) -> Result<(), FormatError> {
        let lower = name.to_ascii_lowercase();
        // `</template>` is handled identically in every insertion
        // mode (WHATWG HTML "in template" end-tag rule): pop
        // elements until a template element has been popped,
        // clear the active formatting elements up to the last
        // marker (the marker a `<template>` start tag inserted),
        // and reset the insertion mode from the remaining stack.
        // A stray `</template>` with no open template is ignored.
        if lower == "template" {
            if self.stack_contains("template") {
                self.pop_until(|tag| tag == "template");
                if self
                    .stack
                    .last()
                    .map(|&id| self.dom.get_tag(id) == Some("template"))
                    .unwrap_or(false)
                {
                    self.stack.pop();
                }
                self.clear_up_to_last_marker();
                self.reset_insertion_mode();
            }
            return Ok(());
        }
        // Foreign-content end tags: pop through the matching
        // foreign element when one is open above the nearest HTML
        // element; otherwise fall through to the mode rules.
        if self.foreign_namespace().is_some() {
            let mut found: Option<spiral_dom::NodeId> = None;
            for &id in self.stack.iter().rev() {
                match self.dom.get_namespace(id) {
                    Some(spiral_dom::Namespace::Html) | None => break,
                    Some(_) => {
                        if self
                            .dom
                            .get_tag(id)
                            .is_some_and(|tag| tag.eq_ignore_ascii_case(&lower))
                        {
                            found = Some(id);
                            break;
                        }
                    }
                }
            }
            if let Some(target) = found {
                while let Some(popped) = self.stack.pop() {
                    if popped == target {
                        break;
                    }
                }
                return Ok(());
            }
        }
        match self.mode {
            InsertionMode::Initial => {
                // Anything else acts as before-html and reprocesses.
                self.mode = InsertionMode::BeforeHtml;
                self.handle_end_tag(name, _position, tokeniser)
            }
            InsertionMode::BeforeHtml => {
                // Anything else: create `<html>` and reprocess in
                // before-head.
                self.create_html()?;
                self.mode = InsertionMode::BeforeHead;
                self.handle_end_tag(name, _position, tokeniser)
            }
            InsertionMode::BeforeHead => {
                if lower == "head" || lower == "body" || lower == "html" || lower == "br" {
                    self.create_head()?;
                    self.mode = InsertionMode::InHead;
                    return self.handle_end_tag(name, _position, tokeniser);
                }
                Ok(())
            }
            InsertionMode::InHead => {
                if lower == "head" {
                    self.close_head_element();
                    self.mode = InsertionMode::AfterHead;
                    return Ok(());
                }
                if lower == "body" || lower == "html" || lower == "br" {
                    self.close_head_element();
                    self.mode = InsertionMode::AfterHead;
                    return self.handle_end_tag(name, _position, tokeniser);
                }
                if lower == "noscript" && self.stack_contains("noscript") {
                    self.pop_until(|tag| tag == "noscript");
                    if self
                        .stack
                        .last()
                        .map(|&id| self.dom.get_tag(id) == Some("noscript"))
                        .unwrap_or(false)
                    {
                        self.stack.pop();
                    }
                    return Ok(());
                }
                if is_rawtext_element(&lower) {
                    self.pop_until(|tag| tag == lower);
                    if self
                        .stack
                        .last()
                        .map(|&id| self.dom.get_tag(id) == Some(&lower))
                        .unwrap_or(false)
                    {
                        self.stack.pop();
                    }
                    return Ok(());
                }
                // Any other end tag: pop through a matching element
                // opened inside the head (e.g. a template mode
                // delegate), unless a special element blocks it.
                if self.stack_contains(&lower) {
                    self.close_in_body(&lower);
                }
                Ok(())
            }
            InsertionMode::AfterHead => {
                if lower == "body" || lower == "html" || lower == "br" {
                    self.create_body()?;
                    self.mode = InsertionMode::InBody;
                    return self.handle_end_tag(name, _position, tokeniser);
                }
                if lower == "head" {
                    return Ok(());
                }
                if (is_rawtext_element(&lower) || lower == "noscript")
                    && self.stack_contains(&lower)
                {
                    // End tag for a head element processed via the
                    // after-head push-back above: pop it in place so
                    // the mode stays after-head for what follows.
                    self.pop_until(|tag| tag == lower);
                    if self
                        .stack
                        .last()
                        .map(|&id| self.dom.get_tag(id) == Some(&lower))
                        .unwrap_or(false)
                    {
                        self.stack.pop();
                    }
                    return Ok(());
                }
                self.mode = InsertionMode::InBody;
                self.handle_end_tag(name, _position, tokeniser)
            }
            InsertionMode::InBody | InsertionMode::InHeadNoscript => {
                if lower == "body" {
                    if self.in_scope("body", &[]) {
                        self.mode = InsertionMode::AfterBody;
                    }
                    return Ok(());
                }
                if lower == "html" {
                    if self.in_scope("body", &[]) {
                        self.mode = InsertionMode::AfterBody;
                        return self.handle_end_tag(name, _position, tokeniser);
                    }
                    return Ok(());
                }
                // Packet 2.1.3: `</noscript>` arm — handles
                // both `InBody` (the noscript element was opened
                // with rawtext, so close means exit rawtext) and
                // `InHeadNoscript` (the noscript element was
                // opened in `<head>`, so close means restore
                // `InHead` mode). The two cases diverge only on
                // the tokeniser / mode handling; the stack pop
                // is the same.
                if lower == "noscript" {
                    if self
                        .stack
                        .iter()
                        .rev()
                        .any(|&id| self.dom.get_tag(id) == Some("noscript"))
                    {
                        self.pop_until(|tag| tag == "noscript");
                        if self
                            .stack
                            .last()
                            .map(|&id| self.dom.get_tag(id) == Some("noscript"))
                            .unwrap_or(false)
                        {
                            self.stack.pop();
                        }
                        match self.mode {
                            InsertionMode::InBody => {
                                if self.rawtext_depth > 0 {
                                    self.rawtext_depth -= 1;
                                    tokeniser.exit_raw_mode();
                                }
                            }
                            InsertionMode::InHeadNoscript => {
                                // Restore `InHead` so the rest
                                // of `<head>` is parsed correctly.
                                self.mode = InsertionMode::InHead;
                            }
                            _ => {}
                        }
                    }
                    return Ok(());
                }
                if lower == "button" {
                    if self.in_scope("button", &["button"]) {
                        // Button scope: implied end tags, then pop
                        // through the button. No marker is cleared:
                        // `<button>` start tags insert no marker
                        // (it is not in the standard's marker list),
                        // so clearing here would steal the marker
                        // of an enclosing cell, template or similar.
                        self.generate_implied_end_tags(None);
                        self.pop_through(&["button"]);
                    }
                    return Ok(());
                }
                if lower == "p" {
                    if !self.in_scope("p", &["button"]) {
                        // No p in button scope: insert an empty p
                        // element and immediately close it.
                        self.create_element("p")?;
                        self.stack.pop();
                        return Ok(());
                    }
                    self.close_paragraph();
                    return Ok(());
                }
                if lower == "li" {
                    if self.in_scope("li", &["ol", "ul"]) {
                        self.generate_implied_end_tags(Some("li"));
                        self.pop_through(&["li"]);
                    }
                    return Ok(());
                }
                if lower == "dd" || lower == "dt" {
                    if self.in_scope(&lower, &[]) {
                        self.generate_implied_end_tags(Some(&lower));
                        self.pop_through(&[&lower]);
                    }
                    return Ok(());
                }
                if matches!(lower.as_str(), "h1" | "h2" | "h3" | "h4" | "h5" | "h6") {
                    if self.in_scope("h1", &[])
                        || self.in_scope("h2", &[])
                        || self.in_scope("h3", &[])
                        || self.in_scope("h4", &[])
                        || self.in_scope("h5", &[])
                        || self.in_scope("h6", &[])
                    {
                        self.generate_implied_end_tags(None);
                        self.pop_through(&["h1", "h2", "h3", "h4", "h5", "h6"]);
                    }
                    return Ok(());
                }
                if lower == "form" {
                    if self.stack_contains("template") {
                        if self.in_scope("form", &[]) {
                            self.generate_implied_end_tags(None);
                            self.pop_through(&["form"]);
                        }
                    } else {
                        // Remove only the form element itself from
                        // the stack: elements opened inside it stay
                        // open (and stay its DOM children).
                        let node = self.form_pointer.take();
                        if let Some(node_id) = node {
                            if self.node_in_scope(node_id) {
                                self.generate_implied_end_tags(None);
                                if let Some(pos) = self.stack.iter().position(|&id| id == node_id) {
                                    self.stack.remove(pos);
                                }
                            }
                        }
                    }
                    return Ok(());
                }
                if matches!(lower.as_str(), "applet" | "marquee" | "object") {
                    if self.in_scope(&lower, &[]) {
                        self.generate_implied_end_tags(None);
                        self.pop_through(&[&lower]);
                        self.clear_up_to_last_marker();
                    }
                    return Ok(());
                }
                // Block end tags: if the element is in scope,
                // generate implied end tags and pop through it.
                if is_block_end_tag(&lower) {
                    if self.in_scope(&lower, &[]) {
                        self.generate_implied_end_tags(None);
                        self.pop_through(&[&lower]);
                    }
                    return Ok(());
                }
                if lower == "br" {
                    // The spec treats `</br>` as `<br>`.
                    return self.handle_start_tag("br", &Vec::new(), _position, tokeniser, false);
                }
                if is_formatting_element(&lower) {
                    self.run_adoption_agency_algorithm(&lower)?;
                    return Ok(());
                }
                self.close_in_body(&lower);
                Ok(())
            }
            InsertionMode::AfterBody => {
                if lower == "html" {
                    self.mode = InsertionMode::AfterAfterBody;
                    return Ok(());
                }
                // Any other end tag: process by the "in body"
                // rules without permanently leaving this mode.
                let saved = std::mem::replace(&mut self.mode, InsertionMode::InBody);
                let result = self.handle_end_tag(name, _position, tokeniser);
                if self.mode == InsertionMode::InBody {
                    self.mode = saved;
                }
                result
            }
            InsertionMode::AfterAfterBody => {
                if lower == "html" {
                    return Ok(());
                }
                // Anything else: switch back to "in body" and
                // reprocess.
                self.mode = InsertionMode::InBody;
                self.handle_end_tag(name, _position, tokeniser)
            }
            // ---- Packet 2.8.3: foster parenting end-tags ----
            InsertionMode::InTable => match lower.as_str() {
                "table" => {
                    if self.in_table_scope(&["table"]) {
                        self.pop_through(&["table"]);
                        self.reset_insertion_mode();
                    }
                    Ok(())
                }
                "body" | "caption" | "col" | "colgroup" | "html" | "tbody" | "td" | "tfoot"
                | "th" | "thead" | "tr" => Ok(()),
                _ => self.with_body_rules(true, |builder| {
                    builder.handle_end_tag(name, _position, tokeniser)
                }),
            },
            InsertionMode::InCaption => match lower.as_str() {
                "caption" => {
                    self.close_caption();
                    Ok(())
                }
                "table" => {
                    if !self.close_caption() {
                        return Ok(());
                    }
                    self.handle_end_tag(name, _position, tokeniser)
                }
                "body" | "col" | "colgroup" | "html" | "tbody" | "td" | "tfoot" | "th"
                | "thead" | "tr" => Ok(()),
                _ => self.with_body_rules(false, |builder| {
                    builder.handle_end_tag(name, _position, tokeniser)
                }),
            },
            InsertionMode::InColumnGroup => match lower.as_str() {
                "colgroup" => {
                    self.close_column_group();
                    Ok(())
                }
                "col" => Ok(()),
                _ => {
                    if !self.close_column_group() {
                        return Ok(());
                    }
                    self.handle_end_tag(name, _position, tokeniser)
                }
            },
            InsertionMode::InTableBody => match lower.as_str() {
                "tbody" | "tfoot" | "thead" => {
                    if self.in_table_scope(&[&lower]) {
                        self.close_table_section();
                    }
                    Ok(())
                }
                "table" => {
                    if !self.close_table_section() {
                        return Ok(());
                    }
                    self.handle_end_tag(name, _position, tokeniser)
                }
                "body" | "caption" | "col" | "colgroup" | "html" | "td" | "th" | "tr" => Ok(()),
                _ => self
                    .with_table_rules(|builder| builder.handle_end_tag(name, _position, tokeniser)),
            },
            InsertionMode::InRow => match lower.as_str() {
                "tr" => {
                    self.close_row();
                    Ok(())
                }
                "table" | "tbody" | "tfoot" | "thead" => {
                    if !self.in_table_scope(&[&lower]) || !self.close_row() {
                        return Ok(());
                    }
                    self.handle_end_tag(name, _position, tokeniser)
                }
                "body" | "caption" | "col" | "colgroup" | "html" | "td" | "th" => Ok(()),
                _ => self
                    .with_table_rules(|builder| builder.handle_end_tag(name, _position, tokeniser)),
            },
            InsertionMode::InCell => match lower.as_str() {
                "td" | "th" => {
                    if self.in_table_scope(&[&lower]) {
                        self.close_cell();
                    }
                    Ok(())
                }
                "table" | "tbody" | "tfoot" | "thead" | "tr" => {
                    if !self.in_table_scope(&[&lower]) || !self.close_cell() {
                        return Ok(());
                    }
                    self.handle_end_tag(name, _position, tokeniser)
                }
                "body" | "caption" | "col" | "colgroup" | "html" => Ok(()),
                _ => self.with_body_rules(false, |builder| {
                    builder.handle_end_tag(name, _position, tokeniser)
                }),
            },
            InsertionMode::InSelect => {
                if lower == "select" {
                    if self.in_scope("select", &[]) {
                        self.pop_through(&["select"]);
                        self.reset_insertion_mode();
                    }
                } else if lower == "option" {
                    if self.current_is(&["option"]) {
                        self.stack.pop();
                    }
                } else if lower == "optgroup" {
                    if self.current_is(&["option"])
                        && self
                            .stack
                            .iter()
                            .rev()
                            .nth(1)
                            .map(|&id| self.dom.get_tag(id) == Some("optgroup"))
                            .unwrap_or(false)
                    {
                        self.stack.pop();
                    }
                    if self.current_is(&["optgroup"]) {
                        self.stack.pop();
                    }
                }
                Ok(())
            }
            InsertionMode::InSelectInTable => match lower.as_str() {
                "caption" | "table" | "tbody" | "tfoot" | "thead" | "tr" | "td" | "th" => {
                    if self.in_table_scope(&[&lower]) {
                        // As in the start-tag arm: only reprocess
                        // after actually closing a select, or the
                        // recursion makes no progress.
                        if self.stack_contains("select") {
                            self.pop_through(&["select"]);
                            self.reset_insertion_mode();
                            self.handle_end_tag(name, _position, tokeniser)
                        } else {
                            Ok(())
                        }
                    } else {
                        Ok(())
                    }
                }
                _ => {
                    let saved = std::mem::replace(&mut self.mode, InsertionMode::InSelect);
                    let result = self.handle_end_tag(name, _position, tokeniser);
                    if self.mode == InsertionMode::InSelect {
                        self.mode = InsertionMode::InSelectInTable;
                    }
                    let _ = saved;
                    result
                }
            },
            InsertionMode::InFrameset => {
                if lower == "noframes" {
                    self.pop_noframes_element();
                    return Ok(());
                }
                if lower == "frameset" {
                    // Pop the current frameset element (unless the
                    // current node is `<html>`).
                    if self.current_is(&["html"]) {
                        return Ok(());
                    }
                    if self.current_is(&["frameset"]) {
                        self.stack.pop();
                    }
                    if self.current_is(&["html"]) {
                        self.mode = InsertionMode::AfterFrameset;
                    }
                }
                Ok(())
            }
            InsertionMode::AfterFrameset => {
                if lower == "noframes" {
                    self.pop_noframes_element();
                    return Ok(());
                }
                if lower == "frameset" {
                    return Ok(());
                }
                if lower == "html" {
                    self.mode = InsertionMode::AfterAfterFrameset;
                }
                Ok(())
            }
            InsertionMode::AfterAfterFrameset => {
                if lower == "noframes" {
                    self.pop_noframes_element();
                }
                Ok(())
            }
            InsertionMode::InTemplate => {
                // `</template>` is handled before this match. Any
                // other end tag seen while still in the initial
                // "in template" mode (no start tag has delegated
                // the content yet) is a parse error and is
                // ignored, per the spec's "in template" mode.
                let _ = _position;
                let _ = tokeniser;
                Ok(())
            }
        }
    }

    fn handle_character(
        &mut self,
        text: &str,
        tokeniser: &super::tokeniser::Tokeniser<'_>,
    ) -> Result<(), FormatError> {
        if self.rawtext_depth > 0 {
            return self.append_text_to_current(text, tokeniser);
        }
        if text.chars().all(|c| c.is_ascii_whitespace()) {
            if matches!(
                self.mode,
                InsertionMode::Initial | InsertionMode::BeforeHtml
            ) {
                return Ok(());
            }
        }
        match self.mode {
            InsertionMode::Initial => {
                if text.chars().all(|c| c.is_ascii_whitespace()) {
                    return Ok(());
                }
                // Leading whitespace is ignored in this mode; the
                // first non-whitespace character starts the document.
                let rest = text.trim_start_matches(|c: char| c.is_ascii_whitespace());
                self.flush_implicit()?;
                self.mode = InsertionMode::InBody;
                return self.handle_character(rest, tokeniser);
            }
            InsertionMode::BeforeHtml => {
                if text.chars().all(|c| c.is_ascii_whitespace()) {
                    return Ok(());
                }
                self.create_html()?;
                self.mode = InsertionMode::BeforeHead;
                return self.handle_character(text, tokeniser);
            }
            InsertionMode::BeforeHead => {
                if text.chars().all(|c| c.is_ascii_whitespace()) {
                    return Ok(());
                }
                // Whitespace before the first real character is
                // ignored here, not carried into the head.
                let rest = text.trim_start_matches(|c: char| c.is_ascii_whitespace());
                self.create_head()?;
                self.mode = InsertionMode::InHead;
                return self.handle_character(rest, tokeniser);
            }
            InsertionMode::InHead => {
                if text.chars().all(|c| c.is_ascii_whitespace()) {
                    return self.append_text_to_current(text, tokeniser);
                }
                // Leading whitespace stays in the head; the first
                // non-whitespace character closes it (characters
                // are processed one by one in the standard).
                let ws_len = text
                    .char_indices()
                    .find(|(_, c)| !c.is_ascii_whitespace())
                    .map(|(index, _)| index)
                    .unwrap_or(text.len());
                if ws_len > 0 {
                    self.append_text_to_current(&text[..ws_len], tokeniser)?;
                    return self.handle_character(&text[ws_len..], tokeniser);
                }
                // Packet 2.1.3: if the stack top is `<noscript>`,
                // keep head+noscript on the stack and switch to
                // `InHeadNoscript` for the duration of the
                // noscript content. This is the same dispatch as
                // the start-tag `_ =>` arm above.
                if self
                    .stack
                    .last()
                    .map(|&id| self.dom.get_tag(id) == Some("noscript"))
                    .unwrap_or(false)
                {
                    self.mode = InsertionMode::InHeadNoscript;
                    return self.handle_character(text, tokeniser);
                }
                self.close_head_element();
                self.create_body()?;
                self.mode = InsertionMode::InBody;
                return self.handle_character(text, tokeniser);
            }
            InsertionMode::InHeadNoscript => {
                // Packet 2.1.3: text inside
                // `<head><noscript>...</noscript>` is a child of
                // `<noscript>` — same handling as `InBody` text.
                // This arm is a near-clone of the `InBody` arm
                // below because the `InBody` arm has logic that
                // mutates the mode (e.g. reconstructs AFE,
                // transitions to `InTable`). We avoid that
                // mutation by replicating the simple text path
                // here. The `InHeadNoscript` mode persists until
                // `</noscript>`.
                self.append_text_to_current(text, tokeniser)
            }
            InsertionMode::AfterHead => {
                if text.chars().all(|c| c.is_ascii_whitespace()) {
                    return self.append_text_to_current(text, tokeniser);
                }
                self.create_body()?;
                self.mode = InsertionMode::InBody;
                return self.handle_character(text, tokeniser);
            }
            InsertionMode::InBody | InsertionMode::AfterBody | InsertionMode::AfterAfterBody => {
                if self.mode == InsertionMode::InBody {
                    if text.chars().any(|c| !c.is_ascii_whitespace()) {
                        self.frameset_ok = false;
                    }
                    self.reconstruct_active_formatting_elements()?;
                }
                self.append_text_to_current(text, tokeniser)
            }
            // ---- Packet 2.8.3: foster parenting characters ----
            InsertionMode::InTable | InsertionMode::InTableBody | InsertionMode::InRow => {
                // Whitespace between rows stays where it is; any
                // other text in a table moves in front of it.
                if self.current_is(&FOSTER_TARGETS) && text.chars().all(|c| c.is_ascii_whitespace())
                {
                    return self.append_text_to_current(text, tokeniser);
                }
                self.with_body_rules(true, |builder| builder.handle_character(text, tokeniser))
            }
            InsertionMode::InCaption | InsertionMode::InCell => {
                self.with_body_rules(false, |builder| builder.handle_character(text, tokeniser))
            }
            InsertionMode::InColumnGroup => {
                if text.chars().all(|c| c.is_ascii_whitespace()) {
                    return self.append_text_to_current(text, tokeniser);
                }
                if !self.close_column_group() {
                    return Ok(());
                }
                self.handle_character(text, tokeniser)
            }
            InsertionMode::InSelect | InsertionMode::InSelectInTable => {
                self.append_text_to_current(text, tokeniser)
            }
            InsertionMode::InTemplate => {
                // Text with no preceding start tag in a template
                // is template content: it lands in the contents
                // fragment via the adjusted insertion location.
                self.append_text_to_current(text, tokeniser)
            }
            InsertionMode::InFrameset
            | InsertionMode::AfterFrameset
            | InsertionMode::AfterAfterFrameset => {
                // Only whitespace character tokens are inserted;
                // other characters are ignored.
                let whitespace: String = text.chars().filter(|c| c.is_ascii_whitespace()).collect();
                if whitespace.is_empty() {
                    Ok(())
                } else {
                    self.append_text_to_current(&whitespace, tokeniser)
                }
            }
        }
    }

    // ------------------------------------------------------------
    // DOM construction helpers
    // ------------------------------------------------------------

    fn flush_implicit(&mut self) -> Result<(), FormatError> {
        if !self.html_created {
            self.create_html()?;
        }
        if !self.head_created {
            self.create_head()?;
        }
        // While a template is open, never auto-create <body>:
        // template content delegated to InBody (or a table mode)
        // must land in the contents fragment, and creating the
        // body here would push it above the template on the
        // stack and hijack the insertion parent.
        if !self.body_created
            && !self.stack_contains("template")
            && matches!(
                self.mode,
                InsertionMode::InBody
                    | InsertionMode::AfterBody
                    | InsertionMode::AfterAfterBody
                    | InsertionMode::InTable
                    | InsertionMode::InCaption
                    | InsertionMode::InColumnGroup
                    | InsertionMode::InTableBody
                    | InsertionMode::InRow
                    | InsertionMode::InCell
                    | InsertionMode::InSelect
                    | InsertionMode::InSelectInTable
            )
        {
            self.create_body()?;
        }
        Ok(())
    }

    fn create_html(&mut self) -> Result<(), FormatError> {
        if self.html_created {
            return Ok(());
        }
        let id = self.dom.create_element("html");
        self.dom
            .append_child(self.dom.root, id)
            .map_err(|e| FormatError::html_tree(0, 0, e.to_string()))?;
        self.stack.push(id);
        self.html_created = true;
        Ok(())
    }

    fn create_head(&mut self) -> Result<(), FormatError> {
        if self.head_created {
            return Ok(());
        }
        if !self.html_created {
            self.create_html()?;
        }
        let html = self
            .stack
            .iter()
            .rev()
            .find(|&&id| self.dom.get_tag(id) == Some("html"))
            .copied()
            .unwrap_or(self.dom.root);
        let id = self.dom.create_element("head");
        self.dom
            .append_child(html, id)
            .map_err(|e| FormatError::html_tree(0, 0, e.to_string()))?;
        self.stack.push(id);
        self.head_created = true;
        Ok(())
    }

    fn create_body(&mut self) -> Result<(), FormatError> {
        if self.body_created {
            return Ok(());
        }
        if !self.html_created {
            self.create_html()?;
        }
        if !self.head_created {
            self.create_head()?;
        }
        let html = self
            .stack
            .iter()
            .rev()
            .find(|&&id| self.dom.get_tag(id) == Some("html"))
            .copied()
            .unwrap_or(self.dom.root);
        let id = self.dom.create_element("body");
        self.dom
            .append_child(html, id)
            .map_err(|e| FormatError::html_tree(0, 0, e.to_string()))?;
        self.stack.push(id);
        self.body_created = true;
        Ok(())
    }

    /// The adjusted insertion location's parent for `parent`:
    /// when the current open element is a `<template>`, new
    /// nodes are appended to its contents `DocumentFragment`
    /// instead of to the element (WHATWG HTML §4.12.3 — template
    /// contents are fragment children, never element children).
    /// Every other parent is used as-is.
    fn adjusted_parent(&self, parent: spiral_dom::NodeId) -> spiral_dom::NodeId {
        if self.dom.node_kind(parent) == Some(spiral_dom::NodeKind::Element)
            && self.dom.get_tag(parent) == Some("template")
        {
            if let Some(content) = self.dom.template_content(parent) {
                return content;
            }
        }
        parent
    }

    /// Insert a `<template>` element with its contents fragment
    /// and switch to the "in template" insertion mode. Shared by
    /// every insertion-mode arm that recognises a template start
    /// tag. A marker is pushed on the active formatting elements
    /// so `</template>` can clear back to it.
    fn create_template_element(
        &mut self,
        attributes: &[crate::token::Attribute],
        position: Position,
        tokeniser: &mut super::tokeniser::Tokeniser<'_>,
    ) -> Result<(), FormatError> {
        let template_id = self.create_element("template")?;
        self.apply_attributes_to_current(attributes, position, tokeniser)?;
        self.dom.create_document_fragment_with_host(template_id);
        self.active_formatting_elements.push(ActiveElement::Marker);
        self.mode = InsertionMode::InTemplate;
        Ok(())
    }

    /// Switch the tokeniser to rawtext/RCDATA/script-data for an
    /// HTML element this builder has just inserted, and record
    /// the open rawtext element in `rawtext_depth`. Called only
    /// at insertion sites for HTML elements: foreign-content
    /// elements (whose start tags the tokeniser delivered while
    /// the current node is in SVG/MathML) and tags ignored by
    /// the current insertion mode never reach an insertion site,
    /// so they never switch the tokeniser. `lower` must already
    /// be lower-cased.
    fn enter_rawtext(&mut self, lower: &str, tokeniser: &mut super::tokeniser::Tokeniser<'_>) {
        if let Some((mode, end_tag)) = super::tokeniser::raw_mode_for_start_tag(lower) {
            tokeniser.enter_raw_mode(mode, end_tag);
            self.rawtext_depth += 1;
        }
    }

    /// Pop an open `<noframes>` element (and anything above it,
    /// which for rawtext content is nothing) off the stack. Used
    /// by the frameset insertion modes, whose `<noframes>` start
    /// tags insert the element via `insert_head_element` and
    /// leave it on the stack for its text content.
    fn pop_noframes_element(&mut self) {
        self.pop_until(|tag| tag == "noframes");
        if self
            .stack
            .last()
            .map(|&id| self.dom.get_tag(id) == Some("noframes"))
            .unwrap_or(false)
        {
            self.stack.pop();
        }
    }

    /// Insert a head-content element ("in head" rules, also used
    /// for these tags seen in body): void elements (`base`,
    /// `link`, `meta`, …) are popped immediately so following
    /// siblings never nest inside them; raw-text elements
    /// (`title`, `style`, `script`, `noframes`, `noscript` in
    /// head) stay on the stack for their text and end tag.
    fn insert_head_element(
        &mut self,
        lower: &str,
        attributes: &[crate::token::Attribute],
        position: Position,
        tokeniser: &mut super::tokeniser::Tokeniser<'_>,
    ) -> Result<(), FormatError> {
        self.create_element(lower)?;
        self.apply_attributes_to_current(attributes, position, tokeniser)?;
        if is_void(lower) {
            self.stack.pop();
        } else {
            self.enter_rawtext(lower, tokeniser);
        }
        Ok(())
    }

    /// Merge a redundant `<html>`/`<body>` start tag's attributes
    /// onto the existing element: only attributes not already
    /// present are added (WHATWG HTML "in body" html/body rules).
    fn merge_attributes_onto(
        &mut self,
        tag: &str,
        attributes: &[crate::token::Attribute],
    ) -> Result<(), FormatError> {
        let Some(&target) = self
            .stack
            .iter()
            .find(|&&id| self.dom.get_tag(id) == Some(tag))
        else {
            return Ok(());
        };
        for attr in attributes {
            if attr.name.is_empty() || self.dom.get_attribute(target, &attr.name).is_some() {
                continue;
            }
            if let Err(e) = self.dom.set_attribute(target, &attr.name, &attr.value) {
                return Err(FormatError::html_tree(0, 0, e.to_string()));
            }
        }
        Ok(())
    }

    /// Pop the `<head>` element off the open-elements stack (the
    /// transition out of "in head").
    fn close_head_element(&mut self) {
        self.pop_until(|tag| tag == "head");
        if self
            .stack
            .last()
            .map(|&id| self.dom.get_tag(id) == Some("head"))
            .unwrap_or(false)
        {
            self.stack.pop();
        }
    }

    /// Reset the insertion mode from the stack of open elements
    /// (the spec's "reset the insertion mode appropriately"),
    /// used after a `</template>` end tag pops its element. The
    /// scan runs from the top of the stack: the first element
    /// that determines a mode wins, with a still-open outer
    /// `<template>` restoring `InTemplate`.
    fn reset_insertion_mode(&mut self) {
        for &id in self.stack.iter().rev() {
            if self.fragment_context_id == Some(id) {
                self.mode = context_to_mode(self.dom.get_tag(id).unwrap_or_default());
                return;
            }
            match self.dom.get_tag(id) {
                Some("caption") => {
                    self.mode = InsertionMode::InCaption;
                    return;
                }
                Some("colgroup") => {
                    self.mode = InsertionMode::InColumnGroup;
                    return;
                }
                Some("select") => {
                    // "in select in table" when a table element is
                    // below the select on the stack.
                    let select_index = self.stack.iter().position(|&x| x == id).unwrap_or(0);
                    let in_table = self.stack[..select_index]
                        .iter()
                        .any(|&below| self.dom.get_tag(below) == Some("table"));
                    self.mode = if in_table {
                        InsertionMode::InSelectInTable
                    } else {
                        InsertionMode::InSelect
                    };
                    return;
                }
                Some("td") | Some("th") => {
                    self.mode = InsertionMode::InCell;
                    return;
                }
                Some("tr") => {
                    self.mode = InsertionMode::InRow;
                    return;
                }
                Some("tbody") | Some("thead") | Some("tfoot") => {
                    self.mode = InsertionMode::InTableBody;
                    return;
                }
                Some("table") => {
                    self.mode = InsertionMode::InTable;
                    return;
                }
                Some("template") => {
                    self.mode = InsertionMode::InTemplate;
                    return;
                }
                Some("head") => {
                    self.mode = InsertionMode::InHead;
                    return;
                }
                Some("body") => {
                    self.mode = InsertionMode::InBody;
                    return;
                }
                Some("frameset") => {
                    self.mode = InsertionMode::InFrameset;
                    return;
                }
                _ => continue,
            }
        }
        self.mode = InsertionMode::InBody;
    }

    fn create_element(&mut self, tag: &str) -> Result<spiral_dom::NodeId, FormatError> {
        self.flush_implicit()?;
        let id = self.dom.create_element(tag);
        self.insert_node(self.current(), id)?;
        self.stack.push(id);
        Ok(id)
    }

    /// Like [`Self::create_element`], for SVG/MathML foreign
    /// content: the element is created in `namespace` and pushed
    /// onto the open-elements stack.
    fn create_element_ns(
        &mut self,
        tag: &str,
        namespace: spiral_dom::Namespace,
    ) -> Result<spiral_dom::NodeId, FormatError> {
        self.flush_implicit()?;
        let id = self.dom.create_element_ns(tag, namespace);
        self.insert_node(self.current(), id)?;
        self.stack.push(id);
        Ok(id)
    }

    /// The namespace of the adjusted current node when it is
    /// foreign (SVG or MathML), else `None`.
    fn foreign_namespace(&self) -> Option<spiral_dom::Namespace> {
        let top = self.stack.last().copied()?;
        let ns = self.dom.get_namespace(top)?;
        if ns.is_html() {
            None
        } else {
            Some(ns)
        }
    }

    /// Whether the current node is an HTML integration point (or
    /// a MathML text integration point for this start tag), so
    /// the token is processed by the ordinary HTML rules even
    /// though it is nested in foreign content.
    fn at_html_integration_point(&self, start_tag: &str) -> bool {
        let Some(&top) = self.stack.last() else {
            return false;
        };
        let Some(ns) = self.dom.get_namespace(top) else {
            return false;
        };
        let tag = self.dom.get_tag(top).unwrap_or("");
        match ns {
            spiral_dom::Namespace::Svg => {
                matches!(tag, "foreignObject" | "desc" | "title")
            }
            spiral_dom::Namespace::Mathml => {
                if matches!(tag, "mi" | "mo" | "mn" | "ms" | "mtext") {
                    !matches!(start_tag, "mglyph" | "malignmark")
                } else if tag == "annotation-xml" {
                    self.dom.get_attribute(top, "encoding").is_some_and(|enc| {
                        enc.eq_ignore_ascii_case("text/html")
                            || enc.eq_ignore_ascii_case("application/xhtml+xml")
                    })
                } else {
                    false
                }
            }
            spiral_dom::Namespace::Html => false,
        }
    }

    /// Insert a foreign element for a start tag seen in foreign
    /// content, with adjusted tag/attribute names. A self-closing
    /// flag is honoured (the element is popped immediately).
    fn handle_foreign_start_tag(
        &mut self,
        lower: &str,
        attributes: &[crate::token::Attribute],
        position: Position,
        tokeniser: &mut super::tokeniser::Tokeniser<'_>,
        self_closing: bool,
        ns: spiral_dom::Namespace,
    ) -> Result<(), FormatError> {
        let adjusted = adjust_foreign_tag(ns, lower);
        self.create_element_ns(adjusted, ns)?;
        self.apply_attributes_adjusted(ns, attributes, position, tokeniser)?;
        if self_closing {
            self.stack.pop();
        }
        Ok(())
    }

    /// Apply attributes to the current element, mapping foreign
    /// attribute names to their adjusted (canonical-case) forms.
    fn apply_attributes_adjusted(
        &mut self,
        ns: spiral_dom::Namespace,
        attributes: &[crate::token::Attribute],
        _position: Position,
        _tokeniser: &super::tokeniser::Tokeniser<'_>,
    ) -> Result<(), FormatError> {
        let current = match self.stack.last() {
            Some(&id) => id,
            None => return Ok(()),
        };
        for attr in attributes {
            if attr.name.is_empty() {
                continue;
            }
            let adjusted = adjust_foreign_attribute(ns, &attr.name);
            self.dom
                .set_attribute(current, adjusted, &attr.value)
                .map_err(|e| FormatError::html_tree(0, 0, e.to_string()))?;
        }
        Ok(())
    }

    fn apply_attributes_to_current(
        &mut self,
        attributes: &[crate::token::Attribute],
        _position: Position,
        _tokeniser: &super::tokeniser::Tokeniser<'_>,
    ) -> Result<(), FormatError> {
        let current = match self.stack.last() {
            Some(&id) => id,
            None => return Ok(()),
        };
        for attr in attributes {
            if attr.name.is_empty() {
                continue;
            }
            if let Err(e) = self.dom.set_attribute(current, &attr.name, &attr.value) {
                return Err(FormatError::html_tree(0, 0, e.to_string()));
            }
        }
        Ok(())
    }

    fn append_text_to_current(
        &mut self,
        text: &str,
        _tokeniser: &super::tokeniser::Tokeniser<'_>,
    ) -> Result<(), FormatError> {
        self.flush_implicit()?;
        let (parent, before) = self.insertion_location(self.current());
        if let Some(children) = self.dom.get_children(parent) {
            let end = before.unwrap_or(children.len());
            if let Some(&previous) = children[..end].last() {
                if let Some(existing) = self.dom.get_text_mut(previous) {
                    existing.content.push_str(text);
                    return Ok(());
                }
            }
        }
        let id = self.dom.create_text(text);
        self.insert_node(self.current(), id)
    }

    /// The current node: the last open element, or the document.
    fn current(&self) -> spiral_dom::NodeId {
        *self.stack.last().unwrap_or(&self.dom.root)
    }

    fn current_is(&self, tags: &[&str]) -> bool {
        self.dom
            .get_tag(self.current())
            .is_some_and(|tag| tags.contains(&tag))
    }

    /// The appropriate place for inserting a node (WHATWG HTML
    /// §13.2.6.1): a parent, and the child index to insert at when
    /// the node goes before a table rather than at the end.
    fn insertion_location(
        &self,
        target: spiral_dom::NodeId,
    ) -> (spiral_dom::NodeId, Option<usize>) {
        let misplaced = self.foster
            && self
                .dom
                .get_tag(target)
                .is_some_and(|tag| FOSTER_TARGETS.contains(&tag));
        if !misplaced {
            return (self.adjusted_parent(target), None);
        }
        for (index, &id) in self.stack.iter().enumerate().rev() {
            if self.fragment_context_id == Some(id) {
                // The real table is outside the fragment.
                return (id, None);
            }
            match self.dom.get_tag(id) {
                Some("template") => return (self.adjusted_parent(id), None),
                Some("table") => {
                    if let Some(parent) = self.dom.get_parent(id) {
                        let children = self.dom.get_children(parent).unwrap_or_default();
                        return (parent, children.iter().position(|&child| child == id));
                    }
                    let above = index.checked_sub(1).map(|i| self.stack[i]);
                    return (self.adjusted_parent(above.unwrap_or(self.dom.root)), None);
                }
                _ => {}
            }
        }
        (*self.stack.first().unwrap_or(&self.dom.root), None)
    }

    fn insert_node(
        &mut self,
        target: spiral_dom::NodeId,
        node: spiral_dom::NodeId,
    ) -> Result<(), FormatError> {
        let (parent, before) = self.insertion_location(target);
        match before {
            Some(index) => self.dom.insert_child(parent, index, node),
            None => self.dom.append_child(parent, node),
        }
        .map_err(|e| FormatError::html_tree(0, 0, e.to_string()))
    }

    // ------------------------------------------------------------
    // Open-element scopes and table structure
    // ------------------------------------------------------------

    /// Handle a token by the "in body" rules without leaving the
    /// current mode, unless the token itself moves to another one
    /// (a nested `<table>`, `<select>` or `<template>`). `foster`
    /// is set where the token is misplaced inside a table.
    fn with_body_rules(
        &mut self,
        foster: bool,
        handle: impl FnOnce(&mut Self) -> Result<(), FormatError>,
    ) -> Result<(), FormatError> {
        let mode = std::mem::replace(&mut self.mode, InsertionMode::InBody);
        self.foster = foster;
        let result = handle(self);
        self.foster = false;
        if self.mode == InsertionMode::InBody {
            self.mode = mode;
        }
        result
    }

    /// Handle a token by the "in table" rules, for the modes that
    /// defer to them, without leaving the current mode.
    fn with_table_rules(
        &mut self,
        handle: impl FnOnce(&mut Self) -> Result<(), FormatError>,
    ) -> Result<(), FormatError> {
        let mode = std::mem::replace(&mut self.mode, InsertionMode::InTable);
        let result = handle(self);
        if self.mode == InsertionMode::InTable {
            self.mode = mode;
        }
        result
    }

    /// Whether the open element `id` starts a new scope (WHATWG
    /// HTML §13.2.4.2 "specific scope"): the HTML list, plus the
    /// SVG foreign-content integration points (`foreignObject`,
    /// `desc`, `title`) and the MathML text integration points
    /// (`mi`, `mo`, `mn`, `ms`, `mtext`, `annotation-xml`).
    /// Foreign boundaries are recognised by namespace, so an
    /// HTML element that happens to share a tag name (such as an
    /// HTML `<title>`) does not start a scope.
    fn is_scope_boundary(&self, id: spiral_dom::NodeId) -> bool {
        let Some(tag) = self.dom.get_tag(id) else {
            return false;
        };
        match self.dom.get_namespace(id) {
            Some(spiral_dom::Namespace::Svg) => {
                matches!(tag, "foreignObject" | "desc" | "title")
            }
            Some(spiral_dom::Namespace::Mathml) => {
                matches!(tag, "mi" | "mo" | "mn" | "ms" | "mtext" | "annotation-xml")
            }
            _ => matches!(
                tag,
                "applet"
                    | "caption"
                    | "html"
                    | "marquee"
                    | "object"
                    | "select"
                    | "table"
                    | "td"
                    | "template"
                    | "th"
            ),
        }
    }

    /// Whether an open element with this tag is in scope: nothing
    /// that starts a new scope is nested inside it (WHATWG HTML
    /// §13.2.4.2). `extra` adds tags that also start a scope.
    fn in_scope(&self, tag: &str, extra: &[&str]) -> bool {
        for &id in self.stack.iter().rev() {
            let Some(open) = self.dom.get_tag(id) else {
                continue;
            };
            if open == tag {
                return true;
            }
            if self.is_scope_boundary(id) || extra.contains(&open) {
                return false;
            }
        }
        false
    }

    /// Whether one of `tags` is open inside the innermost table. The
    /// context element of a fragment is outside it: the fragment
    /// can't close it.
    fn in_table_scope(&self, tags: &[&str]) -> bool {
        for &id in self.stack.iter().rev() {
            if self.fragment_context_id == Some(id) {
                return false;
            }
            match self.dom.get_tag(id) {
                Some(open) if tags.contains(&open) => return true,
                Some("html" | "table" | "template") => return false,
                _ => {}
            }
        }
        false
    }

    /// Pop open elements up to and including the innermost with one
    /// of `tags`. Callers check that there is one.
    fn pop_through(&mut self, tags: &[&str]) {
        while let Some(id) = self.stack.pop() {
            if self.dom.get_tag(id).is_some_and(|tag| tags.contains(&tag)) {
                return;
            }
        }
    }

    /// Clear the stack back to a table, section or row context: pop
    /// until the current node is one of `tags` or a boundary.
    fn clear_stack_to(&mut self, tags: &[&str]) {
        while let Some(&id) = self.stack.last() {
            if self.fragment_context_id == Some(id)
                || self.current_is(tags)
                || self.current_is(&["html", "template"])
            {
                return;
            }
            self.stack.pop();
        }
    }

    // Each `close_*` returns false, changing nothing, when there is no
    // such element to close. The caller then drops the token: trying
    // it again in the same mode would never end.

    fn close_cell(&mut self) -> bool {
        if !self.in_table_scope(&["td", "th"]) {
            return false;
        }
        self.pop_through(&["td", "th"]);
        self.clear_up_to_last_marker();
        self.mode = InsertionMode::InRow;
        true
    }

    fn close_row(&mut self) -> bool {
        if !self.in_table_scope(&["tr"]) {
            return false;
        }
        self.pop_through(&["tr"]);
        self.mode = InsertionMode::InTableBody;
        true
    }

    fn close_table_section(&mut self) -> bool {
        if !self.in_table_scope(&TABLE_SECTIONS) {
            return false;
        }
        self.pop_through(&TABLE_SECTIONS);
        self.mode = InsertionMode::InTable;
        true
    }

    fn close_caption(&mut self) -> bool {
        if !self.in_table_scope(&["caption"]) {
            return false;
        }
        self.pop_through(&["caption"]);
        self.clear_up_to_last_marker();
        self.mode = InsertionMode::InTable;
        true
    }

    fn close_column_group(&mut self) -> bool {
        if !self.current_is(&["colgroup"]) || self.fragment_context_id == Some(self.current()) {
            return false;
        }
        self.stack.pop();
        self.mode = InsertionMode::InTable;
        true
    }

    /// Close an open `<p>`, unless a button or a scope such as a
    /// table cell separates it from the current node.
    fn close_paragraph(&mut self) {
        if self.in_scope("p", &["button"]) {
            self.pop_through(&["p"]);
        }
    }

    /// Generate implied end tags (WHATWG HTML: pop `dd`, `dt`,
    /// `li`, `option`, `optgroup`, `p`, `rb`, `rp`, `rt`, `rtc`
    /// while they are the current node), optionally sparing one
    /// tag.
    fn generate_implied_end_tags(&mut self, except: Option<&str>) {
        while let Some(&top) = self.stack.last() {
            let Some(tag) = self.dom.get_tag(top) else {
                break;
            };
            if matches!(
                tag,
                "dd" | "dt" | "li" | "option" | "optgroup" | "p" | "rb" | "rp" | "rt" | "rtc"
            ) && Some(tag) != except
            {
                self.stack.pop();
            } else {
                break;
            }
        }
    }

    /// The `<li>` start-tag prelude: close a previous `li` in
    /// list-item scope (the loop stops at special elements other
    /// than `address`, `div` and `p`).
    fn close_list_item(&mut self) {
        for &id in self.stack.iter().rev() {
            let tag = self.dom.get_tag(id).unwrap_or("");
            if tag == "li" {
                self.generate_implied_end_tags(Some("li"));
                self.pop_through(&["li"]);
                break;
            }
            if is_special(tag) && !matches!(tag, "address" | "div" | "p") {
                break;
            }
        }
    }

    /// The `<dd>`/`<dt>` start-tag prelude: close a previous
    /// `dd` or `dt` the same way [`Self::close_list_item`] closes
    /// a previous `li`.
    fn close_definition_item(&mut self) {
        for &id in self.stack.iter().rev() {
            let tag = self.dom.get_tag(id).unwrap_or("").to_string();
            if tag == "dd" || tag == "dt" {
                self.generate_implied_end_tags(Some(&tag));
                self.pop_through(&[&tag]);
                break;
            }
            if is_special(&tag) && !matches!(tag.as_str(), "address" | "div" | "p") {
                break;
            }
        }
    }

    /// The "in body" rules for an ordinary end tag. One with nothing
    /// to close is ignored.
    fn close_in_body(&mut self, tag: &str) {
        if is_special(tag) {
            if self.in_scope(tag, &[]) {
                self.pop_through(&[tag]);
            }
            return;
        }
        for &id in self.stack.iter().rev() {
            match self.dom.get_tag(id) {
                Some(open) if open == tag => {
                    self.pop_through(&[tag]);
                    return;
                }
                Some(open) if is_special(open) => return,
                _ => {}
            }
        }
    }

    fn stack_contains(&self, tag: &str) -> bool {
        self.stack
            .iter()
            .any(|&id| self.dom.get_tag(id) == Some(tag))
    }

    /// Pop open elements until the innermost match is the current
    /// node. Changes nothing when no open element matches: a stray
    /// end tag must not close the whole document.
    fn pop_until<F>(&mut self, pred: F)
    where
        F: Fn(&str) -> bool,
    {
        if !self
            .stack
            .iter()
            .any(|&id| self.dom.get_tag(id).is_some_and(&pred))
        {
            return;
        }
        while let Some(&id) = self.stack.last() {
            if let Some(tag) = self.dom.get_tag(id) {
                if pred(tag) {
                    return;
                }
            }
            self.stack.pop();
        }
    }

    #[allow(dead_code)]
    fn set_quirks_mode(&mut self, _quirks: bool) {
        // Deprecated in favour of `Dom::set_quirks_mode`.
    }

    fn push_active_formatting_element(&mut self, node_id: spiral_dom::NodeId) {
        let tag = match self.dom.get_tag(node_id) {
            Some(t) => t.to_string(),
            None => return,
        };
        let attrs = self
            .dom
            .get_attributes(node_id)
            .map(|attrs| attrs.to_vec())
            .unwrap_or_default();

        let mut identical_indices = Vec::new();
        for (i, entry) in self.active_formatting_elements.iter().enumerate().rev() {
            match entry {
                ActiveElement::Marker => break,
                ActiveElement::Element(id) => {
                    if self.dom.get_tag(*id) == Some(&tag) {
                        let entry_attrs = self.dom.get_attributes(*id);
                        if entry_attrs.map(|a| a == attrs).unwrap_or(false) {
                            identical_indices.push(i);
                        }
                    }
                }
            }
        }

        if identical_indices.len() >= 3 {
            let oldest_idx = *identical_indices.last().unwrap();
            self.active_formatting_elements.remove(oldest_idx);
        }

        self.active_formatting_elements
            .push(ActiveElement::Element(node_id));
    }

    fn node_in_scope(&self, node_id: spiral_dom::NodeId) -> bool {
        self.node_in_scope_extra(node_id, &[])
    }

    /// Whether `node_id` is in scope with the default scope
    /// boundaries plus `extra` (e.g. `button` for button scope).
    /// The adoption agency algorithm uses the default list, which
    /// does not include `button`.
    fn node_in_scope_extra(&self, node_id: spiral_dom::NodeId, extra: &[&str]) -> bool {
        let idx = match self.stack.iter().position(|&x| x == node_id) {
            Some(i) => i,
            None => return false,
        };
        for &stack_id in &self.stack[idx..] {
            if stack_id == node_id {
                continue;
            }
            if let Some(tag) = self.dom.get_tag(stack_id) {
                if self.is_scope_boundary(stack_id) || extra.contains(&tag) {
                    return false;
                }
            }
        }
        true
    }

    fn node_in_scope_by_tag(&self, tag: &str, extra: &[&str]) -> bool {
        let node_id = match self
            .stack
            .iter()
            .rev()
            .find(|&&id| self.dom.get_tag(id) == Some(tag))
        {
            Some(&id) => id,
            None => return false,
        };
        self.node_in_scope_extra(node_id, extra)
    }

    fn clear_up_to_last_marker(&mut self) {
        while let Some(entry) = self.active_formatting_elements.pop() {
            if matches!(entry, ActiveElement::Marker) {
                break;
            }
        }
    }

    fn reconstruct_active_formatting_elements(&mut self) -> Result<(), FormatError> {
        if self.active_formatting_elements.is_empty() {
            return Ok(());
        }

        let last_entry = *self.active_formatting_elements.last().unwrap();
        match last_entry {
            ActiveElement::Marker => return Ok(()),
            ActiveElement::Element(id) => {
                if self.stack.contains(&id) {
                    return Ok(());
                }
            }
        }

        let mut index = self.active_formatting_elements.len() - 1;
        loop {
            if index == 0 {
                break;
            }
            let prev = self.active_formatting_elements[index - 1];
            match prev {
                ActiveElement::Marker => break,
                ActiveElement::Element(id) => {
                    if self.stack.contains(&id) {
                        break;
                    }
                }
            }
            index -= 1;
        }

        let mut start_index = index;
        if let ActiveElement::Element(id) = self.active_formatting_elements[start_index] {
            if self.stack.contains(&id) {
                start_index += 1;
            }
        }

        for i in start_index..self.active_formatting_elements.len() {
            let entry = self.active_formatting_elements[i];
            if let ActiveElement::Element(old_id) = entry {
                let tag = self.dom.get_tag(old_id).unwrap().to_string();
                let attrs = self
                    .dom
                    .get_attributes(old_id)
                    .map(|attrs| attrs.to_vec())
                    .unwrap_or_default();

                let clone_id = self.dom.create_element(&tag);
                for attr in attrs {
                    self.dom
                        .set_attribute(clone_id, &attr.0, &attr.1)
                        .map_err(|e| FormatError::html_tree(0, 0, e.to_string()))?;
                }

                self.insert_node(self.current(), clone_id)?;

                self.active_formatting_elements[i] = ActiveElement::Element(clone_id);
                self.stack.push(clone_id);
            }
        }

        Ok(())
    }

    fn run_adoption_agency_algorithm(&mut self, subject: &str) -> Result<(), FormatError> {
        let mut outer_loop_counter = 0;

        while outer_loop_counter < 8 {
            outer_loop_counter += 1;

            let mut formatting_element_idx = None;
            for (idx, entry) in self.active_formatting_elements.iter().enumerate().rev() {
                match entry {
                    ActiveElement::Marker => break,
                    ActiveElement::Element(id) => {
                        if self.dom.get_tag(*id) == Some(subject) {
                            formatting_element_idx = Some(idx);
                            break;
                        }
                    }
                }
            }

            let formatting_element_idx = match formatting_element_idx {
                None => {
                    self.close_in_body(subject);
                    return Ok(());
                }
                Some(idx) => idx,
            };

            let formatting_element = match self.active_formatting_elements[formatting_element_idx] {
                ActiveElement::Element(id) => id,
                _ => unreachable!(),
            };

            if !self.stack.contains(&formatting_element) {
                self.active_formatting_elements
                    .remove(formatting_element_idx);
                return Ok(());
            }

            if !self.node_in_scope(formatting_element) {
                return Ok(());
            }

            let afe_stack_idx = self
                .stack
                .iter()
                .position(|&x| x == formatting_element)
                .unwrap();
            let mut furthest_block = None;
            for &element_id in &self.stack[afe_stack_idx + 1..] {
                if let Some(tag) = self.dom.get_tag(element_id) {
                    if is_special(tag) {
                        furthest_block = Some(element_id);
                        break;
                    }
                }
            }

            let furthest_block = match furthest_block {
                None => {
                    while let Some(pop_id) = self.stack.pop() {
                        if pop_id == formatting_element {
                            break;
                        }
                    }
                    if let Some(afe_idx) = self
                        .active_formatting_elements
                        .iter()
                        .position(|&x| x == ActiveElement::Element(formatting_element))
                    {
                        self.active_formatting_elements.remove(afe_idx);
                    }
                    return Ok(());
                }
                Some(fb) => fb,
            };

            let common_ancestor = match afe_stack_idx.checked_sub(1) {
                Some(above) => self.stack[above],
                None => self.dom.root,
            };

            let mut bookmark = self
                .active_formatting_elements
                .iter()
                .position(|&x| x == ActiveElement::Element(formatting_element))
                .unwrap();

            let mut last_node = furthest_block;
            let mut node = furthest_block;
            let mut inner_loop_counter = 0;

            let mut index = self.stack.iter().position(|&x| x == node).unwrap();
            while inner_loop_counter < 3 {
                inner_loop_counter += 1;
                index -= 1;
                node = self.stack[index];

                let node_afe_pos = self
                    .active_formatting_elements
                    .iter()
                    .position(|&x| x == ActiveElement::Element(node));
                if node_afe_pos.is_none() {
                    self.stack.remove(index);
                    continue;
                }

                if node == formatting_element {
                    break;
                }

                let node_afe_idx = node_afe_pos.unwrap();
                if last_node == furthest_block {
                    bookmark = node_afe_idx + 1;
                }

                let clone_id = {
                    let tag = self.dom.get_tag(node).unwrap().to_string();
                    let attrs = self
                        .dom
                        .get_attributes(node)
                        .map(|attrs| attrs.to_vec())
                        .unwrap_or_default();
                    let cid = self.dom.create_element(&tag);
                    for attr in attrs {
                        self.dom
                            .set_attribute(cid, &attr.0, &attr.1)
                            .map_err(|e| FormatError::html_tree(0, 0, e.to_string()))?;
                    }
                    cid
                };

                self.active_formatting_elements[node_afe_idx] = ActiveElement::Element(clone_id);
                self.stack[index] = clone_id;
                node = clone_id;

                if let Some(parent) = self.dom.get_parent(last_node) {
                    self.dom
                        .remove_child(parent, last_node)
                        .map_err(|e| FormatError::html_tree(0, 0, e.to_string()))?;
                }
                self.dom
                    .append_child(node, last_node)
                    .map_err(|e| FormatError::html_tree(0, 0, e.to_string()))?;

                last_node = node;
            }

            if let Some(parent) = self.dom.get_parent(last_node) {
                self.dom
                    .remove_child(parent, last_node)
                    .map_err(|e| FormatError::html_tree(0, 0, e.to_string()))?;
            }
            self.insert_node(common_ancestor, last_node)?;

            let clone_id = {
                let tag = self.dom.get_tag(formatting_element).unwrap().to_string();
                let attrs = self
                    .dom
                    .get_attributes(formatting_element)
                    .map(|attrs| attrs.to_vec())
                    .unwrap_or_default();
                let cid = self.dom.create_element(&tag);
                for attr in attrs {
                    self.dom
                        .set_attribute(cid, &attr.0, &attr.1)
                        .map_err(|e| FormatError::html_tree(0, 0, e.to_string()))?;
                }
                cid
            };

            if let Some(children) = self.dom.get_children(furthest_block) {
                for child in children {
                    self.dom
                        .remove_child(furthest_block, child)
                        .map_err(|e| FormatError::html_tree(0, 0, e.to_string()))?;
                    self.dom
                        .append_child(clone_id, child)
                        .map_err(|e| FormatError::html_tree(0, 0, e.to_string()))?;
                }
            }

            self.dom
                .append_child(furthest_block, clone_id)
                .map_err(|e| FormatError::html_tree(0, 0, e.to_string()))?;

            if let Some(pos) = self
                .active_formatting_elements
                .iter()
                .position(|&x| x == ActiveElement::Element(formatting_element))
            {
                self.active_formatting_elements.remove(pos);
            }
            if bookmark > self.active_formatting_elements.len() {
                bookmark = self.active_formatting_elements.len();
            }
            self.active_formatting_elements
                .insert(bookmark, ActiveElement::Element(clone_id));

            if let Some(pos) = self.stack.iter().position(|&x| x == formatting_element) {
                self.stack.remove(pos);
            }
            let fb_stack_idx = self
                .stack
                .iter()
                .position(|&x| x == furthest_block)
                .unwrap();
            self.stack.insert(fb_stack_idx + 1, clone_id);
        }

        Ok(())
    }
}

/// Elements that can't hold text or ordinary content directly.
const FOSTER_TARGETS: [&str; 5] = ["table", "tbody", "tfoot", "thead", "tr"];

/// The three kinds of row group.
const TABLE_SECTIONS: [&str; 3] = ["tbody", "tfoot", "thead"];

/// Whether a tag name is one of the raw-text / script-data
/// elements (`<script>`, `<style>`, `<title>`, `<textarea>` and
/// friends). The tokeniser switches to rawtext or script-data
/// mode for these, and the tree builder keeps their body as
/// text rather than routing it through the normal insertion-
/// mode machine.
///
/// Per the WHATWG spec this is the union of the "raw text",
/// RCDATA and "script data" sets. `<plaintext>` is included: it
/// has no end tag, so its raw-body scan runs to EOF. `<noscript>`
/// is not listed because its tokeniser mode is insertion-mode
/// dependent: in `<head>` it is a metadata element; in `<body>`
/// the tree builder drives the rawtext switch via
/// `Tokeniser::enter_raw_mode` / `exit_raw_mode`.
fn is_rawtext_element(tag: &str) -> bool {
    let lower = tag.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "script"
            | "style"
            | "title"
            | "textarea"
            | "xmp"
            | "iframe"
            | "noembed"
            | "noframes"
            | "plaintext"
    )
}

/// Map a fragment-context element to its insertion mode per
/// WHATWG HTML §12.4 step 8.
///
/// `tag` must already be lowercased.
fn context_to_mode(tag: &str) -> InsertionMode {
    match tag {
        "select" => InsertionMode::InSelect,
        "template" => InsertionMode::InTemplate,
        "table" => InsertionMode::InTable,
        "tbody" | "tfoot" | "thead" => InsertionMode::InTableBody,
        "tr" => InsertionMode::InRow,
        "caption" => InsertionMode::InCaption,
        "colgroup" => InsertionMode::InColumnGroup,
        _ => InsertionMode::InBody,
    }
}

/// Whether a fragment-context tag name requires the tokenizer's
/// rawtext state (so the parser keeps appending text to the
/// context element regardless of the next token). This is the
/// union of the RCDATA and RAWTEXT sets from §12.4 step 8
/// (RCDATA: `title`, `textarea`) and step 9 (RAWTEXT:
/// `style`, `script`, `xmp`, `iframe`, `noembed`, `noframes`).
/// `<plaintext>` is included (its scan runs to EOF, having no
/// end tag); `<noscript>` is not listed because its tokeniser
/// mode depends on the scripting flag and insertion mode.
///
/// `tag` must already be lowercased.
fn is_rawtext_context(tag: &str) -> bool {
    matches!(
        tag,
        "title"
            | "textarea"
            | "style"
            | "script"
            | "xmp"
            | "iframe"
            | "noembed"
            | "noframes"
            | "plaintext"
    )
}

/// Whether a start tag breaks out of foreign content (WHATWG
/// HTML §13.2.6.5 "in body" foreign rules): the listed HTML
/// element names, plus `font` when it carries a colour, face or
/// size attribute.
fn is_foreign_breakout(tag: &str, attributes: &[crate::token::Attribute]) -> bool {
    if tag == "font" {
        return attributes.iter().any(|attr| {
            matches!(
                attr.name.to_ascii_lowercase().as_str(),
                "color" | "face" | "size"
            )
        });
    }
    matches!(
        tag,
        "b" | "big"
            | "blockquote"
            | "body"
            | "br"
            | "center"
            | "code"
            | "dd"
            | "div"
            | "dl"
            | "dt"
            | "em"
            | "embed"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "head"
            | "hr"
            | "i"
            | "img"
            | "li"
            | "listing"
            | "menu"
            | "meta"
            | "nobr"
            | "ol"
            | "p"
            | "pre"
            | "ruby"
            | "s"
            | "small"
            | "span"
            | "strong"
            | "strike"
            | "sub"
            | "sup"
            | "table"
            | "tt"
            | "u"
            | "ul"
            | "var"
    )
}

/// The adjusted tag name for a foreign element: the tokeniser
/// lower-cases every tag name, so SVG's camelCase element names
/// are restored from this table (WHATWG HTML §13.2.6.5, SVG tag
/// name adjustment). MathML names are already lower-case except
/// `definitionURL`, which is an attribute, not an element.
fn adjust_foreign_tag(ns: spiral_dom::Namespace, lower: &str) -> &str {
    if ns != spiral_dom::Namespace::Svg {
        return lower;
    }
    match lower {
        "altglyph" => "altGlyph",
        "altglyphdef" => "altGlyphDef",
        "altglyphitem" => "altGlyphItem",
        "animatecolor" => "animateColor",
        "animatemotion" => "animateMotion",
        "animatetransform" => "animateTransform",
        "clippath" => "clipPath",
        "feblend" => "feBlend",
        "fecolormatrix" => "feColorMatrix",
        "fecomponenttransfer" => "feComponentTransfer",
        "fecomposite" => "feComposite",
        "feconvolvematrix" => "feConvolveMatrix",
        "fediffuselighting" => "feDiffuseLighting",
        "fedisplacementmap" => "feDisplacementMap",
        "fedistantlight" => "feDistantLight",
        "fedropshadow" => "feDropShadow",
        "feflood" => "feFlood",
        "fefunca" => "feFuncA",
        "fefuncb" => "feFuncB",
        "fefuncg" => "feFuncG",
        "fefuncr" => "feFuncR",
        "fegaussianblur" => "feGaussianBlur",
        "feimage" => "feImage",
        "femerge" => "feMerge",
        "femergenode" => "feMergeNode",
        "femorphology" => "feMorphology",
        "feoffset" => "feOffset",
        "fepointlight" => "fePointLight",
        "fespecularlighting" => "feSpecularLighting",
        "fespotlight" => "feSpotLight",
        "fetile" => "feTile",
        "feturbulence" => "feTurbulence",
        "foreignobject" => "foreignObject",
        "glyphref" => "glyphRef",
        "lineargradient" => "linearGradient",
        "radialgradient" => "radialGradient",
        "textpath" => "textPath",
        _ => lower,
    }
}

/// The adjusted attribute name for a foreign element (WHATWG
/// HTML §13.2.6.5 attribute adjustment): SVG's camelCase
/// attributes and MathML's `definitionURL` are restored from
/// their tokeniser-lowercased spellings. Names already in
/// canonical form are returned unchanged (as a fresh `String`
/// only when an adjustment applies; callers pass lower-cased
/// tokeniser names).
fn adjust_foreign_attribute(ns: spiral_dom::Namespace, lower: &str) -> &str {
    match ns {
        spiral_dom::Namespace::Svg => match lower {
            "attributename" => "attributeName",
            "attributetype" => "attributeType",
            "basefrequency" => "baseFrequency",
            "baseprofile" => "baseProfile",
            "calcmode" => "calcMode",
            "clippathunits" => "clipPathUnits",
            "contentscripttype" => "contentScriptType",
            "contentstyletype" => "contentStyleType",
            "diffuseconstant" => "diffuseConstant",
            "edgemode" => "edgeMode",
            "externalresourcesrequired" => "externalResourcesRequired",
            "filterunits" => "filterUnits",
            "glyphref" => "glyphRef",
            "gradienttransform" => "gradientTransform",
            "gradientunits" => "gradientUnits",
            "kernelmatrix" => "kernelMatrix",
            "kernelunitlength" => "kernelUnitLength",
            "keypoints" => "keyPoints",
            "keysplines" => "keySplines",
            "keytimes" => "keyTimes",
            "lengthadjust" => "lengthAdjust",
            "limitingconeangle" => "limitingConeAngle",
            "markerheight" => "markerHeight",
            "markerunits" => "markerUnits",
            "markerwidth" => "markerWidth",
            "maskcontentunits" => "maskContentUnits",
            "maskunits" => "maskUnits",
            "numoctaves" => "numOctaves",
            "pathlength" => "pathLength",
            "patterncontentunits" => "patternContentUnits",
            "patterntransform" => "patternTransform",
            "patternunits" => "patternUnits",
            "pointsatx" => "pointsAtX",
            "pointsaty" => "pointsAtY",
            "pointsatz" => "pointsAtZ",
            "preservealpha" => "preserveAlpha",
            "preserveaspectratio" => "preserveAspectRatio",
            "primitiveunits" => "primitiveUnits",
            "refx" => "refX",
            "refy" => "refY",
            "repeatcount" => "repeatCount",
            "repeatdur" => "repeatDur",
            "requiredextensions" => "requiredExtensions",
            "requiredfeatures" => "requiredFeatures",
            "specularconstant" => "specularConstant",
            "specularexponent" => "specularExponent",
            "spreadmethod" => "spreadMethod",
            "startoffset" => "startOffset",
            "stddeviation" => "stdDeviation",
            "stitchtiles" => "stitchTiles",
            "surfacescale" => "surfaceScale",
            "systemlanguage" => "systemLanguage",
            "tablevalues" => "tableValues",
            "targetx" => "targetX",
            "targety" => "targetY",
            "textlength" => "textLength",
            "viewbox" => "viewBox",
            "viewtarget" => "viewTarget",
            "xchannelselector" => "xChannelSelector",
            "ychannelselector" => "yChannelSelector",
            "zoomandpan" => "zoomAndPan",
            _ => lower,
        },
        spiral_dom::Namespace::Mathml => match lower {
            "definitionurl" => "definitionURL",
            _ => lower,
        },
        spiral_dom::Namespace::Html => lower,
    }
}

/// Whether a tag name is one of the HTML5 void elements (which
/// have no end tag and cannot contain children).
fn is_void(tag: &str) -> bool {
    matches!(
        tag,
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "source"
            | "track"
            | "wbr"
    )
}

/// Whether a tag name is block-level enough to close a `<p>` when
/// it appears.
///
/// The M4.4.1 minimum is a small subset; the full list is in
/// HTML5 § 4.4.5 and lands in M5+.
fn is_block_level(tag: &str) -> bool {
    matches!(
        tag,
        "address"
            | "article"
            | "aside"
            | "blockquote"
            | "details"
            | "dialog"
            | "dd"
            | "div"
            | "dl"
            | "dt"
            | "fieldset"
            | "figcaption"
            | "figure"
            | "footer"
            | "form"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "header"
            | "hgroup"
            | "hr"
            | "li"
            | "main"
            | "nav"
            | "ol"
            | "p"
            | "pre"
            | "search"
            | "section"
            | "table"
            | "ul"
    )
}

/// Whether a tag name is one of the block-level end tags with
/// the "in body" scope + implied-end-tags rule (`</div>` and
/// friends). `p`, headings, `li`, `dd`/`dt`, `form`, `button`
/// and `applet`/`marquee`/`object` have their own end-tag rules
/// and are handled before this set.
fn is_block_end_tag(tag: &str) -> bool {
    matches!(
        tag,
        "address"
            | "article"
            | "aside"
            | "blockquote"
            | "center"
            | "details"
            | "dialog"
            | "dir"
            | "div"
            | "dl"
            | "fieldset"
            | "figcaption"
            | "figure"
            | "footer"
            | "header"
            | "hgroup"
            | "listing"
            | "main"
            | "menu"
            | "nav"
            | "ol"
            | "pre"
            | "search"
            | "section"
            | "summary"
            | "ul"
    )
}

/// Whether a tag is a formatting element.
fn is_formatting_element(tag: &str) -> bool {
    matches!(
        tag,
        "a" | "b"
            | "big"
            | "code"
            | "em"
            | "font"
            | "i"
            | "nobr"
            | "s"
            | "small"
            | "strike"
            | "strong"
            | "tt"
            | "u"
    )
}

/// Whether a tag belongs to the "special" category in WHATWG HTML.
fn is_special(tag: &str) -> bool {
    matches!(
        tag,
        "address"
            | "applet"
            | "area"
            | "article"
            | "aside"
            | "base"
            | "basefont"
            | "bgsound"
            | "blockquote"
            | "body"
            | "br"
            | "button"
            | "caption"
            | "center"
            | "col"
            | "colgroup"
            | "dd"
            | "details"
            | "dir"
            | "div"
            | "dl"
            | "dt"
            | "embed"
            | "fieldset"
            | "figcaption"
            | "figure"
            | "footer"
            | "form"
            | "frame"
            | "frameset"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "head"
            | "header"
            | "hgroup"
            | "hr"
            | "html"
            | "iframe"
            | "img"
            | "input"
            | "keygen"
            | "li"
            | "link"
            | "listing"
            | "main"
            | "marquee"
            | "menu"
            | "meta"
            | "nav"
            | "noembed"
            | "noframes"
            | "noscript"
            | "object"
            | "ol"
            | "p"
            | "param"
            | "plaintext"
            | "pre"
            | "script"
            | "search"
            | "section"
            | "select"
            | "source"
            | "style"
            | "summary"
            | "table"
            | "tbody"
            | "td"
            | "template"
            | "textarea"
            | "tfoot"
            | "th"
            | "thead"
            | "title"
            | "tr"
            | "track"
            | "ul"
            | "wbr"
            | "xmp"
    )
}
