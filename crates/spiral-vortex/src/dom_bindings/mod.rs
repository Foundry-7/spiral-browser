//! DOM bindings — bridge between the JS engine and the DOM tree.
//!
//! Vortex needs to expose `document`, `window`, and the full DOM API
//! to JavaScript. The collection/reflection object shapes live in
//! [`crate::builtins::dom`]; this module assembles the `Document`
//! and `Window` roots from them.
//!
//! Phase 1 (tree-walking interpreter): objects are snapshots — the
//! interpreter has no member/call dispatch yet, so the live
//! re-resolution semantics stay in `spiral-dom` (`NodeList` /
//! `HTMLCollection::resolve`) until M2-05 wires property access.
//! Phase 2: `document.getElementById`, `createElement`,
//! `appendChild`, `setAttribute`, `textContent`, `innerHTML` as
//! callable bindings. Phase 3: full event dispatch
//! (`addEventListener`, `dispatchEvent`, `MouseEvent`,
//! `KeyboardEvent`, etc.).

use crate::builtins::dom;
use crate::value::object::JsObject;
use crate::value::JsValue;
use spiral_dom::Dom;

/// Create the `document` object that JS code sees.
///
/// Carries the document's `DocumentType` (`doctype`, or `null`
/// when the document has none), the `documentElement` (first
/// element child of the document root, or `null`), and the
/// root's `childNodes` NodeList, all resolved from `dom` at
/// build time.
pub fn create_document_object(dom: &Dom) -> JsObject {
    let mut doc = JsObject::new("Document");
    let doctype = dom
        .doctype_id()
        .and_then(|id| dom::create_document_type_object(id, dom))
        .map_or(JsValue::Null, JsValue::Object);
    doc.set("doctype", doctype);
    let root_children = dom.child_node_list(dom.root);
    let document_element = root_children
        .resolve(dom)
        .into_iter()
        .find(|&id| dom.get_tag(id).is_some())
        .and_then(|id| dom::create_element_object(id, dom))
        .map_or(JsValue::Null, JsValue::Object);
    doc.set("documentElement", document_element);
    doc.set(
        "childNodes",
        JsValue::Object(dom::create_node_list_object(&root_children, dom)),
    );
    doc
}

/// Create the `window` object (the global object for browser JS).
pub fn create_window_object() -> JsObject {
    let mut window = JsObject::new("Window");
    window.set("length", JsValue::Number(0.0));
    window
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::builtins::dom::create_element_object;
    use spiral_dom::Dom;

    #[test]
    fn test_document_object_shape_via_builders() {
        // The constructors are exercised here; wiring them into
        // the interpreter lands with member dispatch (M2-05).
        // (Their orphan-audit baseline entries were retired in
        // M2-04 now that crate tests reference them.)
        let mut dom = Dom::new();
        let dt = dom.create_document_type("html", "", "");
        dom.append_child(dom.root, dt).unwrap();
        let html = dom.create_element("html");
        dom.set_attribute(html, "id", "root-el").unwrap();
        dom.append_child(dom.root, html).unwrap();
        let doc = create_document_object(&dom);
        assert_eq!(doc.class, "Document");
        let JsValue::Object(doctype) = doc.get("doctype").expect("doctype") else {
            panic!("doctype must be an object");
        };
        assert_eq!(doctype.class, "DocumentType");
        assert_eq!(doctype.get("name"), Some(&JsValue::String("html".into())));
        let JsValue::Object(element) = doc.get("documentElement").expect("documentElement") else {
            panic!("documentElement must be an object");
        };
        assert_eq!(element.get("id"), Some(&JsValue::String("root-el".into())));
        // Builder-level agreement: the same element object the
        // document assembly uses.
        let direct = create_element_object(html, &dom).expect("element object");
        assert_eq!(direct.get("tagName"), element.get("tagName"));
    }

    #[test]
    fn test_document_without_doctype_or_elements() {
        let dom = Dom::new();
        let doc = create_document_object(&dom);
        assert_eq!(doc.get("doctype"), Some(&JsValue::Null));
        assert_eq!(doc.get("documentElement"), Some(&JsValue::Null));
        let window = create_window_object();
        assert_eq!(window.class, "Window");
        assert_eq!(window.get("length"), Some(&JsValue::Number(0.0)));
    }
}
