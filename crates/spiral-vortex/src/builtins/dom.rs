//! DOM collection/reflection JS-object builders.
//!
//! The interpreter has no member/call dispatch yet (Phase-1
//! tree-walker; see M2-05), so these builders produce the plain
//! data shape of each DOM interface — `length`, indexed items,
//! reflected properties — as `JsObject` snapshots taken from a
//! [`Dom`] at build time. Liveness guarantees (`NodeList` /
//! `HTMLCollection` re-reading the tree) live in `spiral-dom`,
//! where `resolve` re-reads on every call; the objects built
//! here freeze that resolution. When member dispatch lands,
//! these builders become the backing representation behind
//! live getters without shape changes.

use crate::value::object::JsObject;
use crate::value::JsValue;
use spiral_dom::{Attr, Dom, DomTokenList, HTMLCollection, NamedNodeMap, NodeId, NodeList};

fn set_indexed(obj: &JsObject, items: Vec<JsValue>) {
    let len = items.len();
    for (index, item) in items.into_iter().enumerate() {
        obj.set(index.to_string(), item);
    }
    obj.set("length", JsValue::Number(len as f64));
}

/// Build an `Attr` object (`name`/`value`) from a snapshot.
pub fn create_attr_object(attr: &Attr) -> JsObject {
    let obj = JsObject::new("Attr");
    obj.set("name", JsValue::String(attr.name.clone()));
    obj.set("value", JsValue::String(attr.value.clone()));
    obj
}

/// Build a `NamedNodeMap` object: `length`, indexed `Attr`
/// objects, and each attribute also reachable by name
/// (`map.getNamedItem("id")` / `map.id` in a live binding).
pub fn create_named_node_map_object(map: &NamedNodeMap) -> JsObject {
    let obj = JsObject::new("NamedNodeMap");
    let items: Vec<JsValue> = map
        .attrs()
        .iter()
        .map(|attr| JsValue::Object(create_attr_object(attr)))
        .collect();
    set_indexed(&obj, items);
    for attr in map.attrs() {
        obj.set(attr.name.clone(), JsValue::Object(create_attr_object(attr)));
    }
    obj
}

/// Build a `DOMTokenList` object snapshot: `length`, indexed
/// tokens, and `value` (the joined backing attribute).
pub fn create_dom_token_list_object(list: &DomTokenList, dom: &Dom) -> JsObject {
    let obj = JsObject::new("DOMTokenList");
    let items: Vec<JsValue> = list.tokens(dom).into_iter().map(JsValue::String).collect();
    set_indexed(&obj, items);
    obj.set("value", JsValue::String(list.value(dom)));
    obj
}

/// Build a `NodeList` object from the list's current resolution
/// in `dom`; each item is an element/text/comment object.
pub fn create_node_list_object(list: &NodeList, dom: &Dom) -> JsObject {
    let obj = JsObject::new("NodeList");
    let items: Vec<JsValue> = collection_items(list.resolve(dom), dom);
    set_indexed(&obj, items);
    obj
}

/// Build an `HTMLCollection` object from the collection's
/// current resolution in `dom`.
pub fn create_html_collection_object(collection: &HTMLCollection, dom: &Dom) -> JsObject {
    let obj = JsObject::new("HTMLCollection");
    let items: Vec<JsValue> = collection_items(collection.resolve(dom), dom);
    set_indexed(&obj, items);
    obj
}

fn collection_items(ids: Vec<NodeId>, dom: &Dom) -> Vec<JsValue> {
    ids.into_iter()
        .filter_map(|id| create_node_object(id, dom))
        .collect()
}

/// Build the JS object for one arena node: elements carry the
/// reflected global attributes plus collection views
/// (`childNodes`, `children`, `classList`, `attributes`,
/// `dataset`); text/comment carry `data`; fragments carry
/// their `childNodes`. Returns `None` for unknown ids.
pub fn create_node_object(id: NodeId, dom: &Dom) -> Option<JsValue> {
    use spiral_dom::NodeKind;
    match dom.node_kind(id)? {
        NodeKind::Element => Some(JsValue::Object(create_element_object(id, dom)?)),
        NodeKind::Text => {
            let obj = JsObject::new("Text");
            obj.set(
                "data",
                JsValue::String(
                    dom.get_text(id)
                        .map(|t| t.content.clone())
                        .unwrap_or_default(),
                ),
            );
            Some(JsValue::Object(obj))
        }
        NodeKind::Comment => {
            let obj = JsObject::new("Comment");
            obj.set(
                "data",
                JsValue::String(
                    dom.get_node(id)
                        .and_then(|n| match n {
                            spiral_dom::Node::Comment(c) => Some(c.content.clone()),
                            _ => None,
                        })
                        .unwrap_or_default(),
                ),
            );
            Some(JsValue::Object(obj))
        }
        NodeKind::DocumentFragment => {
            let obj = JsObject::new("DocumentFragment");
            let list = dom.child_node_list(id);
            obj.set(
                "childNodes",
                JsValue::Object(create_node_list_object(&list, dom)),
            );
            let children = dom.element_children(id);
            obj.set(
                "children",
                JsValue::Object(create_html_collection_object(&children, dom)),
            );
            Some(JsValue::Object(obj))
        }
        NodeKind::DocumentType => create_document_type_object(id, dom).map(JsValue::Object),
        NodeKind::Document => None,
    }
}

/// Build an `Element` object with reflected global attributes
/// (WHATWG HTML §3.2): `id`, `className`, `title`, `hidden`,
/// `tabIndex`, `contentEditable`, `inert`, `popover`, `lang`,
/// `dir`, plus `tagName` (uppercased), `localName`, `classList`,
/// `attributes`, `dataset`, `childNodes`, and `children`.
/// Returns `None` when `id` is not an element.
pub fn create_element_object(id: NodeId, dom: &Dom) -> Option<JsObject> {
    let tag = dom.get_tag(id)?.to_string();
    let obj = JsObject::new("Element");
    obj.set("tagName", JsValue::String(tag.to_uppercase()));
    obj.set("localName", JsValue::String(tag));
    obj.set("id", JsValue::String(dom.reflected_id(id)));
    obj.set("className", JsValue::String(dom.reflected_class_name(id)));
    obj.set("title", JsValue::String(dom.reflected_title(id)));
    obj.set("hidden", JsValue::Bool(dom.reflected_hidden(id)));
    obj.set(
        "tabIndex",
        JsValue::Number(dom.reflected_tabindex(id) as f64),
    );
    obj.set(
        "contentEditable",
        JsValue::String(dom.reflected_content_editable(id)),
    );
    obj.set("inert", JsValue::Bool(dom.reflected_inert(id)));
    // `popover` reflects as null in the No Popover state
    // (attribute absent), else the limited-to-known-values
    // keyword string.
    obj.set(
        "popover",
        if dom.has_attribute(id, "popover") {
            JsValue::String(dom.reflected_popover(id))
        } else {
            JsValue::Null
        },
    );
    // `lang` / `xml:lang` / `dir` reflection (M2-12): reflected
    // strings read straight from the content attributes (true
    // IDL reflection methods on `Dom` land with the DOM task).
    // `dir` is enumerated (limited to known values): "ltr" for
    // "ltr", "rtl" for "rtl", "auto" for "auto", "ltr" otherwise
    // (invalid-value default; absent attribute also "ltr").
    obj.set("lang", JsValue::String(dom.reflected_string(id, "lang")));
    obj.set(
        "dir",
        JsValue::String(match dom.get_attribute(id, "dir") {
            Some(v) if v.eq_ignore_ascii_case("rtl") => "rtl".to_string(),
            Some(v) if v.eq_ignore_ascii_case("auto") => "auto".to_string(),
            _ => "ltr".to_string(),
        }),
    );
    let class_list = dom.class_token_list(id);
    obj.set(
        "classList",
        JsValue::Object(create_dom_token_list_object(&class_list, dom)),
    );
    if let Some(map) = dom.named_node_map(id) {
        obj.set(
            "attributes",
            JsValue::Object(create_named_node_map_object(&map)),
        );
    }
    obj.set("dataset", JsValue::Object(create_dataset_object(id, dom)));
    let child_nodes = dom.child_node_list(id);
    obj.set(
        "childNodes",
        JsValue::Object(create_node_list_object(&child_nodes, dom)),
    );
    let children = dom.element_children(id);
    obj.set(
        "children",
        JsValue::Object(create_html_collection_object(&children, dom)),
    );
    Some(obj)
}

/// Build a `DOMStringMap` (`dataset`) object: one property per
/// supported `data-*` attribute, keyed by camelCase property
/// name.
pub fn create_dataset_object(id: NodeId, dom: &Dom) -> JsObject {
    let obj = JsObject::new("DOMStringMap");
    for property in dom.dataset_names(id) {
        if let Some(value) = dom.dataset_get(id, &property) {
            obj.set(property, JsValue::String(value));
        }
    }
    obj
}

/// Build a `DocumentType` object (`name`/`publicId`/`systemId`)
/// for the DOCTYPE node `id`; `None` for non-DOCTYPE ids.
pub fn create_document_type_object(id: NodeId, dom: &Dom) -> Option<JsObject> {
    let dt = dom.get_document_type(id)?;
    let obj = JsObject::new("DocumentType");
    obj.set("name", JsValue::String(dt.name.clone()));
    obj.set("publicId", JsValue::String(dt.public_id.clone()));
    obj.set("systemId", JsValue::String(dt.system_id.clone()));
    Some(obj)
}

#[cfg(test)]
mod tests {
    use super::*;
    use spiral_dom::Dom;

    fn sample_dom() -> (Dom, NodeId, NodeId) {
        let mut dom = Dom::new();
        let div = dom.create_element("div");
        dom.set_attribute(div, "id", "main").unwrap();
        dom.set_attribute(div, "class", "alpha beta").unwrap();
        dom.set_attribute(div, "data-user-id", "42").unwrap();
        dom.set_attribute(div, "tabindex", "2").unwrap();
        let span = dom.create_element("span");
        let text = dom.create_text("hello");
        dom.append_child(div, span).unwrap();
        dom.append_child(div, text).unwrap();
        dom.append_child(dom.root, div).unwrap();
        (dom, div, span)
    }

    fn prop(obj: &JsObject, key: &str) -> JsValue {
        obj.get(key).expect("property present")
    }

    #[test]
    fn test_element_object_reflection() {
        let (dom, div, _) = sample_dom();
        let el = create_element_object(div, &dom).expect("element object");
        assert_eq!(el.class(), "Element");
        assert_eq!(prop(&el, "tagName"), JsValue::String("DIV".into()));
        assert_eq!(prop(&el, "localName"), JsValue::String("div".into()));
        assert_eq!(prop(&el, "id"), JsValue::String("main".into()));
        assert_eq!(prop(&el, "className"), JsValue::String("alpha beta".into()));
        assert_eq!(prop(&el, "tabIndex"), JsValue::Number(2.0));
        assert_eq!(prop(&el, "hidden"), JsValue::Bool(false));
        assert_eq!(
            prop(&el, "contentEditable"),
            JsValue::String("inherit".into())
        );
        assert_eq!(prop(&el, "inert"), JsValue::Bool(false));
        assert_eq!(prop(&el, "popover"), JsValue::Null);
        assert_eq!(prop(&el, "lang"), JsValue::String("".into()));
        assert_eq!(prop(&el, "dir"), JsValue::String("ltr".into()));
        // classList snapshot
        let JsValue::Object(class_list) = prop(&el, "classList") else {
            panic!("classList must be an object");
        };
        assert_eq!(class_list.class(), "DOMTokenList");
        assert_eq!(prop(&class_list, "length"), JsValue::Number(2.0));
        assert_eq!(prop(&class_list, "1"), JsValue::String("beta".into()));
        assert_eq!(
            prop(&class_list, "value"),
            JsValue::String("alpha beta".into())
        );
        // dataset snapshot uses camelCase property names
        let JsValue::Object(dataset) = prop(&el, "dataset") else {
            panic!("dataset must be an object");
        };
        assert_eq!(dataset.class(), "DOMStringMap");
        assert_eq!(prop(&dataset, "userId"), JsValue::String("42".into()));
        // attributes NamedNodeMap snapshot
        let JsValue::Object(attrs) = prop(&el, "attributes") else {
            panic!("attributes must be an object");
        };
        assert_eq!(attrs.class(), "NamedNodeMap");
        assert_eq!(prop(&attrs, "length"), JsValue::Number(4.0));
        let JsValue::Object(id_attr) = prop(&attrs, "id") else {
            panic!("named attr must be an object");
        };
        assert_eq!(id_attr.class(), "Attr");
        assert_eq!(prop(&id_attr, "value"), JsValue::String("main".into()));
    }

    #[test]
    fn test_lang_dir_reflection() {
        let mut dom = Dom::new();
        let div = dom.create_element("div");
        dom.set_attribute(div, "lang", "en-AU").unwrap();
        dom.set_attribute(div, "dir", "rtl").unwrap();
        dom.append_child(dom.root, div).unwrap();
        let el = create_element_object(div, &dom).expect("element object");
        assert_eq!(prop(&el, "lang"), JsValue::String("en-AU".into()));
        assert_eq!(prop(&el, "dir"), JsValue::String("rtl".into()));

        let mut dom2 = Dom::new();
        let span = dom2.create_element("span");
        dom2.set_attribute(span, "dir", "bogus").unwrap();
        dom2.append_child(dom2.root, span).unwrap();
        let el2 = create_element_object(span, &dom2).expect("element object");
        assert_eq!(prop(&el2, "lang"), JsValue::String("".into()));
        // Invalid dir value takes the invalid-value default.
        assert_eq!(prop(&el2, "dir"), JsValue::String("ltr".into()));
    }

    #[test]
    fn test_node_list_and_html_collection_objects() {
        let (dom, div, span) = sample_dom();
        let el = create_element_object(div, &dom).expect("element object");
        let JsValue::Object(child_nodes) = prop(&el, "childNodes") else {
            panic!("childNodes must be an object");
        };
        assert_eq!(child_nodes.class(), "NodeList");
        assert_eq!(prop(&child_nodes, "length"), JsValue::Number(2.0));
        let JsValue::Object(first) = prop(&child_nodes, "0") else {
            panic!("first child must be an object");
        };
        assert_eq!(prop(&first, "localName"), JsValue::String("span".into()));
        let JsValue::Object(second) = prop(&child_nodes, "1") else {
            panic!("second child must be an object");
        };
        assert_eq!(second.class(), "Text");
        assert_eq!(prop(&second, "data"), JsValue::String("hello".into()));
        // children HTMLCollection: elements only
        let JsValue::Object(children) = prop(&el, "children") else {
            panic!("children must be an object");
        };
        assert_eq!(children.class(), "HTMLCollection");
        assert_eq!(prop(&children, "length"), JsValue::Number(1.0));
        // direct builders agree
        let live = dom.child_node_list(div);
        assert_eq!(create_node_list_object(&live, &dom).class(), "NodeList");
        let frozen = dom.static_node_list(vec![span]);
        let frozen_obj = create_node_list_object(&frozen, &dom);
        assert_eq!(prop(&frozen_obj, "length"), JsValue::Number(1.0));
        assert!(create_element_object(dom.root, &dom).is_none());
    }

    #[test]
    fn test_document_type_object() {
        let mut dom = Dom::new();
        let dt = dom.create_document_type("html", "-//W3C//DTD HTML 4.01//EN", "sys.dtd");
        dom.append_child(dom.root, dt).unwrap();
        let obj = create_document_type_object(dt, &dom).expect("doctype object");
        assert_eq!(obj.class(), "DocumentType");
        assert_eq!(prop(&obj, "name"), JsValue::String("html".into()));
        assert_eq!(
            prop(&obj, "publicId"),
            JsValue::String("-//W3C//DTD HTML 4.01//EN".into())
        );
        assert_eq!(prop(&obj, "systemId"), JsValue::String("sys.dtd".into()));
        let div = dom.create_element("div");
        assert!(create_document_type_object(div, &dom).is_none());
    }

    #[test]
    fn test_token_list_and_named_map_builders() {
        let (dom, div, _) = sample_dom();
        let list = dom.class_token_list(div);
        let obj = create_dom_token_list_object(&list, &dom);
        assert_eq!(prop(&obj, "0"), JsValue::String("alpha".into()));
        let map = dom.named_node_map(div).expect("map");
        let map_obj = create_named_node_map_object(&map);
        let JsValue::Object(first) = prop(&map_obj, "0") else {
            panic!("first attr must be an object");
        };
        assert_eq!(prop(&first, "name"), JsValue::String("id".into()));
        let attr_obj = create_attr_object(&spiral_dom::Attr {
            name: "href".to_string(),
            value: "#x".to_string(),
        });
        assert_eq!(prop(&attr_obj, "value"), JsValue::String("#x".into()));
    }
}
