//! DOM bindings — bridge between the JS engine and the DOM tree.
//!
//! Vortex needs to expose `document`, `window`, and the full DOM API
//! to JavaScript. The collection/reflection object shapes live in
//! [`crate::builtins::dom`]; this module assembles the `Document`
//! and `Window` roots from them.
//!
//! Phase 1 (tree-walking interpreter): objects are snapshots
//! resolved from `dom` at build time, so the live
//! re-resolution semantics stay in `spiral-dom` (`NodeList` /
//! `HTMLCollection::resolve`).
//!
//! Phase 2 (M3-24): live page bindings over a shared
//! `Rc<RefCell<Dom>>` the host keeps for layout —
//! `document.getElementById` / `getElementsByTagName`,
//! `createElement` / `createTextNode` /
//! `createDocumentFragment`, element `appendChild` /
//! `removeChild`, `setAttribute` family, `textContent` and
//! reflected `id`/`className` accessors, `document.title`,
//! and `addEventListener` registration with host-side
//! dispatch ([`dispatch_page_event`]). Still deferred:
//! `innerHTML` parsing, selectors, capture/bubble
//! propagation, and input events.
//!
//! Live node objects carry their arena id in the
//! non-enumerable `__spiralNodeId` own property so a method
//! receiving another node (`appendChild(child)`) can find
//! the child's arena slot. It is observable to scripts that
//! go looking for it; that is accepted for this slice (the
//! subset is documented, not hidden).

use std::cell::RefCell;
use std::rc::Rc;

use crate::builtins::dom;
use crate::error::VortexResult;
use crate::runtime::Vortex;
use crate::value::object::{JsObject, PropDesc};
use crate::value::JsValue;
use crate::vm::interpreter::{
    syntax_error_pub, type_error_pub, FlowError, FlowResult, Interpreter,
};
use spiral_dom::{Dom, NodeId, NodeKind};

/// Create the `document` object that JS code sees.
///
/// Carries the document's `DocumentType` (`doctype`, or `null`
/// when the document has none), the `documentElement` (first
/// element child of the document root, or `null`), and the
/// root's `childNodes` NodeList, all resolved from `dom` at
/// build time.
pub fn create_document_object(dom: &Dom) -> JsObject {
    let doc = JsObject::new("Document");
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
    let window = JsObject::new("Window");
    window.set("length", JsValue::Number(0.0));
    window
}

/// The shared arena-DOM handle behind the live bindings:
/// the host (renderer) keeps one clone to re-render from
/// after scripts run; native methods borrow it per call.
pub type PageDom = Rc<RefCell<Dom>>;

/// One registered event listener (target key, type,
/// callback). Target keys are `"document"`, `"window"`, or
/// `"node:<arena id>"` for elements.
pub struct ListenerEntry {
    target: String,
    ty: String,
    callback: JsValue,
}

/// Shared listener registry behind `addEventListener`
/// (M3-24). The host drains it through
/// [`dispatch_page_event`].
pub type PageListeners = Rc<RefCell<Vec<ListenerEntry>>>;

/// A fresh, empty listener registry.
pub fn new_listener_registry() -> PageListeners {
    Rc::new(RefCell::new(Vec::new()))
}

/// Non-enumerable own property carrying a live object's
/// arena id (see the module docs).
const NODE_ID_PROP: &str = "__spiralNodeId";

fn dom_type_error(message: impl Into<String>) -> FlowError {
    type_error_pub(message.into())
}

fn map_dom_error(err: impl std::fmt::Debug) -> FlowError {
    dom_type_error(format!("{err:?}"))
}

/// The arena id a live node object carries, if any.
fn node_id_of(value: &JsValue) -> Option<NodeId> {
    let obj = match value {
        JsValue::Object(obj) | JsValue::Function(obj) => obj,
        _ => return None,
    };
    match obj.get_own(NODE_ID_PROP) {
        Some(JsValue::Number(n)) if n >= 0.0 => Some(n as NodeId),
        _ => None,
    }
}

/// Argument `index` as a WebIDL DOMString (missing → empty).
fn arg_string(interp: &mut Interpreter, args: &[JsValue], index: usize) -> FlowResult<String> {
    match args.get(index) {
        Some(value) => interp.to_js_string(value),
        None => Ok(String::new()),
    }
}

/// A `textContent` setter value: `null`/`undefined` clear
/// (DOM "set on null" treatment), everything else converts.
fn text_value_string(interp: &mut Interpreter, value: &JsValue) -> FlowResult<String> {
    match value {
        JsValue::Null | JsValue::Undefined => Ok(String::new()),
        _ => interp.to_js_string(value),
    }
}

/// Concatenated text of `id`'s subtree (its own text for
/// text/comment nodes), in document order.
fn collect_text_into(dom: &Dom, id: NodeId, out: &mut String) {
    match dom.node_kind(id) {
        Some(NodeKind::Text) => {
            if let Some(text) = dom.get_text(id) {
                out.push_str(&text.content);
            }
        }
        Some(NodeKind::Comment) => {
            if let Some(spiral_dom::Node::Comment(comment)) = dom.get_node(id) {
                out.push_str(&comment.content);
            }
        }
        _ => {}
    }
    if let Some(children) = dom.get_children(id) {
        for child in children {
            collect_text_into(dom, child, out);
        }
    }
}

fn text_content_of(dom: &Dom, id: NodeId) -> String {
    let mut text = String::new();
    collect_text_into(dom, id, &mut text);
    text
}

/// Replace `id`'s text: text/comment nodes take the value
/// directly; element/fragment/document nodes lose all
/// children and gain one text node (none for empty text),
/// per DOM `textContent` setter semantics.
fn set_text_content_of(dom: &mut Dom, id: NodeId, text: &str) -> Result<(), String> {
    match dom.node_kind(id) {
        Some(NodeKind::Text) => {
            if let Some(node) = dom.get_text_mut(id) {
                node.content = text.to_string();
            }
            Ok(())
        }
        Some(NodeKind::Comment) => match dom.get_node_mut(id) {
            Some(spiral_dom::Node::Comment(comment)) => {
                comment.content = text.to_string();
                Ok(())
            }
            _ => Err("comment node vanished".to_string()),
        },
        Some(NodeKind::Element | NodeKind::DocumentFragment | NodeKind::Document) => {
            if let Some(children) = dom.get_children(id) {
                for child in children {
                    dom.remove_child(id, child)
                        .map_err(|err| format!("{err:?}"))?;
                }
            }
            if !text.is_empty() {
                let node = dom.create_text(text);
                dom.append_child(id, node)
                    .map_err(|err| format!("{err:?}"))?;
            }
            Ok(())
        }
        _ => Err("node cannot have text content".to_string()),
    }
}

/// Detach `child` from its current parent (the move half of
/// `appendChild`, which the arena's append does not do).
fn detach(dom: &mut Dom, child: NodeId) {
    if let Some(parent) = dom.get_parent(child) {
        let _ = dom.remove_child(parent, child);
    }
}

/// Whether `ancestor` is `id` itself or one of its parents
/// (the `appendChild` hierarchy check).
fn is_ancestor_or_self(dom: &Dom, ancestor: NodeId, id: NodeId) -> bool {
    let mut current = Some(id);
    while let Some(node) = current {
        if node == ancestor {
            return true;
        }
        current = dom.get_parent(node);
    }
    false
}

/// First element in document order whose reflected `id`
/// equals `sought` (dynamic `getElementById` semantics over
/// the live tree).
fn find_element_by_id(dom: &Dom, sought: &str) -> Option<NodeId> {
    fn walk(dom: &Dom, id: NodeId, sought: &str) -> Option<NodeId> {
        if dom.get_tag(id).is_some() && dom.reflected_id(id) == sought {
            return Some(id);
        }
        for child in dom.get_children(id).unwrap_or_default() {
            if let Some(found) = walk(dom, child, sought) {
                return Some(found);
            }
        }
        None
    }
    walk(dom, dom.root, sought)
}

/// All element descendants of `id` in document order
/// (the `*` query behind `getElementsByTagName`).
fn all_elements(dom: &Dom, id: NodeId, out: &mut Vec<NodeId>) {
    for child in dom.get_children(id).unwrap_or_default() {
        if dom.get_tag(child).is_some() {
            out.push(child);
        }
        all_elements(dom, child, out);
    }
}

fn define_node_id(obj: &JsObject, id: NodeId) {
    obj.define_descriptor(
        NODE_ID_PROP,
        PropDesc::data_attrs(JsValue::Number(id as f64), false, false, false),
    );
}

#[derive(Clone, Copy)]
enum Reflected {
    Id,
    ClassName,
}

/// The live `textContent` accessor pair for `id`.
fn make_text_content_accessor(
    interp: &mut Interpreter,
    dom: &PageDom,
    id: NodeId,
) -> (JsValue, JsValue) {
    let dom_get = Rc::clone(dom);
    let getter = interp.make_native("get textContent", 0, move |_interp, _this, _args, _new| {
        let arena = dom_get.borrow();
        Ok(JsValue::String(text_content_of(&arena, id)))
    });
    let dom_set = Rc::clone(dom);
    let setter = interp.make_native("set textContent", 1, move |interp, _this, args, _new| {
        let value = args.first().cloned().unwrap_or(JsValue::Undefined);
        let text = text_value_string(interp, &value)?;
        let mut arena = dom_set.borrow_mut();
        set_text_content_of(&mut arena, id, &text).map_err(map_dom_error)?;
        Ok(JsValue::Undefined)
    });
    (getter, setter)
}

/// The live reflected-attribute accessor pair (`id` /
/// `className`) for `id`.
fn make_reflected_accessor(
    interp: &mut Interpreter,
    dom: &PageDom,
    id: NodeId,
    which: Reflected,
) -> (JsValue, JsValue) {
    let (get_name, set_name) = match which {
        Reflected::Id => ("get id", "set id"),
        Reflected::ClassName => ("get className", "set className"),
    };
    let dom_get = Rc::clone(dom);
    let getter = interp.make_native(get_name, 0, move |_interp, _this, _args, _new| {
        let arena = dom_get.borrow();
        let value = match which {
            Reflected::Id => arena.reflected_id(id),
            Reflected::ClassName => arena.reflected_class_name(id),
        };
        Ok(JsValue::String(value))
    });
    let dom_set = Rc::clone(dom);
    let setter = interp.make_native(set_name, 1, move |interp, _this, args, _new| {
        let value = args.first().cloned().unwrap_or(JsValue::Undefined);
        let text = text_value_string(interp, &value)?;
        let mut arena = dom_set.borrow_mut();
        let result = match which {
            Reflected::Id => arena.set_reflected_id(id, &text),
            Reflected::ClassName => arena.set_reflected_class_name(id, &text),
        };
        result.map_err(map_dom_error)?;
        Ok(JsValue::Undefined)
    });
    (getter, setter)
}

/// `addEventListener(type, callback)` for one target key.
fn make_add_event_listener(
    interp: &mut Interpreter,
    target: String,
    listeners: &PageListeners,
) -> JsValue {
    let registry = Rc::clone(listeners);
    interp.make_native("addEventListener", 2, move |interp, _this, args, _new| {
        let ty = arg_string(interp, &args, 0)?;
        let callback = args.get(1).cloned().unwrap_or(JsValue::Undefined);
        if !interp.is_callable(&callback) {
            return Err(dom_type_error(
                "addEventListener callback is not a function",
            ));
        }
        registry.borrow_mut().push(ListenerEntry {
            target: target.clone(),
            ty,
            callback,
        });
        Ok(JsValue::Undefined)
    })
}

fn same_callable(a: &JsValue, b: &JsValue) -> bool {
    match (a, b) {
        (JsValue::Object(x), JsValue::Object(y)) => x.same_object(y),
        (JsValue::Function(x), JsValue::Function(y)) => x.same_object(y),
        _ => false,
    }
}

/// `removeEventListener(type, callback?)` for one target key.
fn make_remove_event_listener(
    interp: &mut Interpreter,
    target: String,
    listeners: &PageListeners,
) -> JsValue {
    let registry = Rc::clone(listeners);
    interp.make_native(
        "removeEventListener",
        2,
        move |interp, _this, args, _new| {
            let ty = arg_string(interp, &args, 0)?;
            let callback = args.get(1).cloned();
            registry.borrow_mut().retain(|entry| {
                !(entry.target == target
                    && entry.ty == ty
                    && callback
                        .as_ref()
                        .is_none_or(|cb| same_callable(&entry.callback, cb)))
            });
            Ok(JsValue::Undefined)
        },
    )
}

/// `appendChild(child)` for the element/fragment `parent`.
fn make_append_child(interp: &mut Interpreter, dom: &PageDom, parent: NodeId) -> JsValue {
    let arena = Rc::clone(dom);
    interp.make_native("appendChild", 1, move |_interp, _this, args, _new| {
        let child_arg = args.first().cloned().unwrap_or(JsValue::Undefined);
        let child = node_id_of(&child_arg)
            .ok_or_else(|| dom_type_error("appendChild argument is not a DOM node"))?;
        {
            let mut arena = arena.borrow_mut();
            if is_ancestor_or_self(&arena, child, parent) {
                return Err(dom_type_error(
                    "appendChild would create a cycle: the node is an ancestor of the parent",
                ));
            }
            detach(&mut arena, child);
            arena.append_child(parent, child).map_err(map_dom_error)?;
        }
        Ok(child_arg)
    })
}

/// `removeChild(child)` for the element/fragment `parent`.
fn make_remove_child(interp: &mut Interpreter, dom: &PageDom, parent: NodeId) -> JsValue {
    let arena = Rc::clone(dom);
    interp.make_native("removeChild", 1, move |_interp, _this, args, _new| {
        let child_arg = args.first().cloned().unwrap_or(JsValue::Undefined);
        let child = node_id_of(&child_arg)
            .ok_or_else(|| dom_type_error("removeChild argument is not a DOM node"))?;
        arena
            .borrow_mut()
            .remove_child(parent, child)
            .map_err(map_dom_error)?;
        Ok(child_arg)
    })
}

/// `setAttribute(name, value)` for element `id`. The name
/// goes through the HTML normalisation the arena leaves to
/// this layer (`Dom::html_attribute_name`).
fn make_set_attribute(interp: &mut Interpreter, dom: &PageDom, id: NodeId) -> JsValue {
    let arena = Rc::clone(dom);
    interp.make_native("setAttribute", 2, move |interp, _this, args, _new| {
        let name = Dom::html_attribute_name(&arg_string(interp, &args, 0)?);
        let value = arg_string(interp, &args, 1)?;
        arena
            .borrow_mut()
            .set_attribute(id, &name, &value)
            .map_err(map_dom_error)?;
        Ok(JsValue::Undefined)
    })
}

fn make_get_attribute(interp: &mut Interpreter, dom: &PageDom, id: NodeId) -> JsValue {
    let arena = Rc::clone(dom);
    interp.make_native("getAttribute", 1, move |interp, _this, args, _new| {
        let name = Dom::html_attribute_name(&arg_string(interp, &args, 0)?);
        let arena = arena.borrow();
        Ok(match arena.get_attribute(id, &name) {
            Some(value) => JsValue::String(value.to_string()),
            None => JsValue::Null,
        })
    })
}

fn make_has_attribute(interp: &mut Interpreter, dom: &PageDom, id: NodeId) -> JsValue {
    let arena = Rc::clone(dom);
    interp.make_native("hasAttribute", 1, move |interp, _this, args, _new| {
        let name = Dom::html_attribute_name(&arg_string(interp, &args, 0)?);
        Ok(JsValue::Bool(arena.borrow().has_attribute(id, &name)))
    })
}

fn make_remove_attribute(interp: &mut Interpreter, dom: &PageDom, id: NodeId) -> JsValue {
    let arena = Rc::clone(dom);
    interp.make_native("removeAttribute", 1, move |interp, _this, args, _new| {
        let name = Dom::html_attribute_name(&arg_string(interp, &args, 0)?);
        arena.borrow_mut().remove_attribute(id, &name);
        Ok(JsValue::Undefined)
    })
}

/// An indexed collection object (`length` + `0..n`) whose
/// items are live node objects, collected at call time.
fn make_live_collection(
    interp: &mut Interpreter,
    dom: &PageDom,
    listeners: &PageListeners,
    class: &'static str,
    ids: Vec<NodeId>,
) -> JsObject {
    let obj = JsObject::new(class);
    let mut count = 0usize;
    for id in ids {
        if let Some(item) = live_node_value(interp, dom, listeners, id) {
            obj.set(count.to_string(), item);
            count += 1;
        }
    }
    obj.set("length", JsValue::Number(count as f64));
    obj
}

/// Build the live JS object for arena node `id`: the
/// snapshot shape from `builtins::dom` enriched with its
/// arena id, live accessors, and mutating methods.
/// `None` for unknown ids and the document root.
fn live_node_value(
    interp: &mut Interpreter,
    dom: &PageDom,
    listeners: &PageListeners,
    id: NodeId,
) -> Option<JsValue> {
    let snapshot = {
        let arena = dom.borrow();
        dom::create_node_object(id, &arena)?
    };
    let JsValue::Object(obj) = snapshot else {
        return Some(snapshot);
    };
    enrich_node(interp, &obj, dom, listeners, id);
    Some(JsValue::Object(obj))
}

fn enrich_node(
    interp: &mut Interpreter,
    obj: &JsObject,
    dom: &PageDom,
    listeners: &PageListeners,
    id: NodeId,
) {
    define_node_id(obj, id);
    let kind = dom.borrow().node_kind(id);
    match kind {
        Some(NodeKind::Text) => {
            let (get, set) = make_text_content_accessor(interp, dom, id);
            obj.define_descriptor(
                "textContent",
                PropDesc::accessor(Some(get), Some(set), true, true),
            );
            let dom_get = Rc::clone(dom);
            let data_get = interp.make_native("get data", 0, move |_interp, _this, _args, _new| {
                let arena = dom_get.borrow();
                let text = arena
                    .get_text(id)
                    .map(|node| node.content.clone())
                    .unwrap_or_default();
                Ok(JsValue::String(text))
            });
            let dom_set = Rc::clone(dom);
            let data_set = interp.make_native("set data", 1, move |interp, _this, args, _new| {
                let value = args.first().cloned().unwrap_or(JsValue::Undefined);
                let text = text_value_string(interp, &value)?;
                let mut arena = dom_set.borrow_mut();
                if let Some(node) = arena.get_text_mut(id) {
                    node.content = text;
                }
                Ok(JsValue::Undefined)
            });
            obj.define_descriptor(
                "data",
                PropDesc::accessor(Some(data_get), Some(data_set), true, true),
            );
        }
        Some(NodeKind::Comment) => {
            let (get, set) = make_text_content_accessor(interp, dom, id);
            obj.define_descriptor(
                "textContent",
                PropDesc::accessor(Some(get), Some(set), true, true),
            );
        }
        Some(NodeKind::Element | NodeKind::DocumentFragment) => {
            let (get, set) = make_text_content_accessor(interp, dom, id);
            obj.define_descriptor(
                "textContent",
                PropDesc::accessor(Some(get), Some(set), true, true),
            );
            obj.set("appendChild", make_append_child(interp, dom, id));
            obj.set("removeChild", make_remove_child(interp, dom, id));
            obj.set(
                "addEventListener",
                make_add_event_listener(interp, format!("node:{id}"), listeners),
            );
            obj.set(
                "removeEventListener",
                make_remove_event_listener(interp, format!("node:{id}"), listeners),
            );
            // Live child collections (items are live objects,
            // unlike the snapshot builder's frozen ones).
            let (child_nodes, children) = {
                let arena = dom.borrow();
                (
                    arena.child_node_list(id).resolve(&arena),
                    arena.element_children(id).resolve(&arena),
                )
            };
            obj.set(
                "childNodes",
                JsValue::Object(make_live_collection(
                    interp,
                    dom,
                    listeners,
                    "NodeList",
                    child_nodes,
                )),
            );
            obj.set(
                "children",
                JsValue::Object(make_live_collection(
                    interp,
                    dom,
                    listeners,
                    "HTMLCollection",
                    children,
                )),
            );
            if kind == Some(NodeKind::Element) {
                let (get, set) = make_reflected_accessor(interp, dom, id, Reflected::Id);
                obj.define_descriptor("id", PropDesc::accessor(Some(get), Some(set), true, true));
                let (get, set) = make_reflected_accessor(interp, dom, id, Reflected::ClassName);
                obj.define_descriptor(
                    "className",
                    PropDesc::accessor(Some(get), Some(set), true, true),
                );
                obj.set("setAttribute", make_set_attribute(interp, dom, id));
                obj.set("getAttribute", make_get_attribute(interp, dom, id));
                obj.set("hasAttribute", make_has_attribute(interp, dom, id));
                obj.set("removeAttribute", make_remove_attribute(interp, dom, id));
            }
        }
        _ => {}
    }
}

/// The live `document.title` accessor pair: reads the
/// `<title>` element's text (empty when absent); writing
/// creates the element under `<head>` when missing.
fn make_title_accessor(interp: &mut Interpreter, dom: &PageDom) -> (JsValue, JsValue) {
    let dom_get = Rc::clone(dom);
    let getter = interp.make_native("get title", 0, move |_interp, _this, _args, _new| {
        let arena = dom_get.borrow();
        let text = arena
            .descendants_by_tag(arena.root, "title")
            .first()
            .map(|&title| text_content_of(&arena, title))
            .unwrap_or_default();
        Ok(JsValue::String(text))
    });
    let dom_set = Rc::clone(dom);
    let setter = interp.make_native("set title", 1, move |interp, _this, args, _new| {
        let value = args.first().cloned().unwrap_or(JsValue::Undefined);
        let text = text_value_string(interp, &value)?;
        let mut arena = dom_set.borrow_mut();
        let title = match arena
            .descendants_by_tag(arena.root, "title")
            .first()
            .copied()
        {
            Some(existing) => existing,
            None => {
                let created = arena.create_element("title");
                let parent = arena
                    .descendants_by_tag(arena.root, "head")
                    .first()
                    .copied()
                    .or_else(|| {
                        arena
                            .descendants_by_tag(arena.root, "html")
                            .first()
                            .copied()
                    })
                    .unwrap_or(arena.root);
                arena.append_child(parent, created).map_err(map_dom_error)?;
                created
            }
        };
        set_text_content_of(&mut arena, title, &text).map_err(map_dom_error)?;
        Ok(JsValue::Undefined)
    });
    (getter, setter)
}

fn valid_tag_name(tag: &str) -> bool {
    !tag.is_empty()
        && tag
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':'))
}

/// Enrich the snapshot `document` object with live methods,
/// `body`, live `documentElement`, and the `title` accessor.
fn enrich_document(
    interp: &mut Interpreter,
    doc: &JsObject,
    dom: &PageDom,
    listeners: &PageListeners,
) {
    define_node_id(doc, dom.borrow().root);

    let document_element = {
        let arena = dom.borrow();
        arena
            .child_node_list(arena.root)
            .resolve(&arena)
            .into_iter()
            .find(|&id| arena.get_tag(id).is_some())
    };
    doc.set(
        "documentElement",
        document_element
            .and_then(|id| live_node_value(interp, dom, listeners, id))
            .unwrap_or(JsValue::Null),
    );
    let body = {
        let arena = dom.borrow();
        arena
            .descendants_by_tag(arena.root, "body")
            .first()
            .copied()
    };
    doc.set(
        "body",
        body.and_then(|id| live_node_value(interp, dom, listeners, id))
            .unwrap_or(JsValue::Null),
    );

    let (get, set) = make_title_accessor(interp, dom);
    doc.define_descriptor(
        "title",
        PropDesc::accessor(Some(get), Some(set), true, true),
    );

    let dom_lookup = Rc::clone(dom);
    let listeners_lookup = Rc::clone(listeners);
    let get_by_id = interp.make_native("getElementById", 1, move |interp, _this, args, _new| {
        let sought = arg_string(interp, &args, 0)?;
        if sought.is_empty() {
            return Ok(JsValue::Null);
        }
        let found = {
            let arena = dom_lookup.borrow();
            find_element_by_id(&arena, &sought)
        };
        Ok(found
            .and_then(|id| live_node_value(interp, &dom_lookup, &listeners_lookup, id))
            .unwrap_or(JsValue::Null))
    });
    doc.set("getElementById", get_by_id);

    let dom_tags = Rc::clone(dom);
    let listeners_tags = Rc::clone(listeners);
    let get_by_tag = interp.make_native(
        "getElementsByTagName",
        1,
        move |interp, _this, args, _new| {
            let tag = arg_string(interp, &args, 0)?;
            let ids = {
                let arena = dom_tags.borrow();
                if tag == "*" {
                    let mut all = Vec::new();
                    all_elements(&arena, arena.root, &mut all);
                    all
                } else {
                    arena.descendants_by_tag(arena.root, &tag)
                }
            };
            Ok(JsValue::Object(make_live_collection(
                interp,
                &dom_tags,
                &listeners_tags,
                "HTMLCollection",
                ids,
            )))
        },
    );
    doc.set("getElementsByTagName", get_by_tag);

    let dom_create = Rc::clone(dom);
    let listeners_create = Rc::clone(listeners);
    let create_element =
        interp.make_native("createElement", 1, move |interp, _this, args, _new| {
            let tag = arg_string(interp, &args, 0)?;
            if !valid_tag_name(&tag) {
                return Err(syntax_error_pub(
                    "The string did not match the expected pattern.".to_string(),
                ));
            }
            let id = dom_create.borrow_mut().create_element(&tag.to_lowercase());
            Ok(
                live_node_value(interp, &dom_create, &listeners_create, id)
                    .unwrap_or(JsValue::Null),
            )
        });
    doc.set("createElement", create_element);

    let dom_text = Rc::clone(dom);
    let listeners_text = Rc::clone(listeners);
    let create_text_node =
        interp.make_native("createTextNode", 1, move |interp, _this, args, _new| {
            let text = arg_string(interp, &args, 0)?;
            let id = dom_text.borrow_mut().create_text(&text);
            Ok(live_node_value(interp, &dom_text, &listeners_text, id).unwrap_or(JsValue::Null))
        });
    doc.set("createTextNode", create_text_node);

    let dom_fragment = Rc::clone(dom);
    let listeners_fragment = Rc::clone(listeners);
    let create_fragment = interp.make_native(
        "createDocumentFragment",
        0,
        move |interp, _this, _args, _new| {
            let id = dom_fragment.borrow_mut().create_document_fragment();
            Ok(
                live_node_value(interp, &dom_fragment, &listeners_fragment, id)
                    .unwrap_or(JsValue::Null),
            )
        },
    );
    doc.set("createDocumentFragment", create_fragment);

    doc.set(
        "addEventListener",
        make_add_event_listener(interp, "document".to_string(), listeners),
    );
    doc.set(
        "removeEventListener",
        make_remove_event_listener(interp, "document".to_string(), listeners),
    );
}

/// Install the live `document`/`window` globals for a page
/// whose arena DOM is `dom` (M3-24), and return the
/// `(document, window)` values for host-side event dispatch
/// ([`dispatch_page_event`]). Called once per navigation on
/// a fresh runtime.
pub(crate) fn install_page_dom(
    interp: &mut Interpreter,
    dom: PageDom,
    listeners: PageListeners,
) -> (JsValue, JsValue) {
    let doc_obj = {
        let arena = dom.borrow();
        create_document_object(&arena)
    };
    enrich_document(interp, &doc_obj, &dom, &listeners);
    let document = JsValue::Object(doc_obj);

    let window_obj = create_window_object();
    window_obj.set("document", document.clone());
    window_obj.set("window", JsValue::Object(window_obj.clone()));
    window_obj.set("self", JsValue::Object(window_obj.clone()));
    for name in ["setTimeout", "setInterval", "clearTimeout", "clearInterval"] {
        if let Some(timer_fn) = interp.global_value(name) {
            window_obj.set(name, timer_fn);
        }
    }
    window_obj.set(
        "addEventListener",
        make_add_event_listener(interp, "window".to_string(), &listeners),
    );
    window_obj.set(
        "removeEventListener",
        make_remove_event_listener(interp, "window".to_string(), &listeners),
    );
    let window = JsValue::Object(window_obj);

    interp.define_global("document", document.clone());
    interp.define_global("window", window.clone());
    (document, window)
}

/// Dispatch one lifecycle event (`DOMContentLoaded`, `load`)
/// to the listeners registered for `target` (`"document"` /
/// `"window"` / `"node:<id>"`), in registration order, each
/// with a fresh `{type, target, currentTarget}` event object
/// and `this` bound to the target. A throwing listener does
/// not stop the rest (browser error reporting is per
/// listener); the first failure is returned after all ran.
/// Returns how many listeners were invoked.
pub fn dispatch_page_event(
    vortex: &mut Vortex,
    listeners: &PageListeners,
    target: &str,
    ty: &str,
    target_value: &JsValue,
) -> VortexResult<usize> {
    let callbacks: Vec<JsValue> = {
        let registry = listeners.borrow();
        registry
            .iter()
            .filter(|entry| entry.target == target && entry.ty == ty)
            .map(|entry| entry.callback.clone())
            .collect()
    };
    let mut first_error: Option<crate::error::VortexError> = None;
    let mut ran = 0usize;
    for callback in callbacks {
        ran += 1;
        let event = JsObject::new("Event");
        event.set("type", JsValue::String(ty.to_string()));
        event.set("target", target_value.clone());
        event.set("currentTarget", target_value.clone());
        event.set("bubbles", JsValue::Bool(target == "document"));
        if let Err(err) =
            vortex.call_value(callback, target_value.clone(), vec![JsValue::Object(event)])
        {
            if first_error.is_none() {
                first_error = Some(err);
            }
        }
    }
    match first_error {
        Some(err) => Err(err),
        None => Ok(ran),
    }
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
        assert_eq!(doctype.get("name"), Some(JsValue::String("html".into())));
        let JsValue::Object(element) = doc.get("documentElement").expect("documentElement") else {
            panic!("documentElement must be an object");
        };
        assert_eq!(element.get("id"), Some(JsValue::String("root-el".into())));
        // Builder-level agreement: the same element object the
        // document assembly uses.
        let direct = create_element_object(html, &dom).expect("element object");
        assert_eq!(direct.get("tagName"), element.get("tagName"));
    }

    #[test]
    fn test_document_without_doctype_or_elements() {
        let dom = Dom::new();
        let doc = create_document_object(&dom);
        assert_eq!(doc.get("doctype"), Some(JsValue::Null));
        assert_eq!(doc.get("documentElement"), Some(JsValue::Null));
        let window = create_window_object();
        assert_eq!(window.class, "Window");
        assert_eq!(window.get("length"), Some(JsValue::Number(0.0)));
    }

    /// A minimal live page: `html > body > div#app` with a
    /// text child, under a shared handle.
    fn sample_page() -> (PageDom, NodeId, NodeId) {
        let mut dom = Dom::new();
        let app = dom.create_element("div");
        dom.set_attribute(app, "id", "app").unwrap();
        let text = dom.create_text("Original");
        dom.append_child(app, text).unwrap();
        let body = dom.create_element("body");
        dom.append_child(body, app).unwrap();
        let html = dom.create_element("html");
        dom.append_child(html, body).unwrap();
        dom.append_child(dom.root, html).unwrap();
        (Rc::new(RefCell::new(dom)), app, body)
    }

    #[test]
    fn live_bindings_mutate_the_arena_dom() {
        let (handle, app, body) = sample_page();
        let listeners = new_listener_registry();
        let mut vortex = Vortex::new();
        vortex.init().unwrap();
        vortex.attach_page_dom(Rc::clone(&handle), listeners);
        vortex
            .execute(
                "const app = document.getElementById('app'); \
                 app.setAttribute('data-before', app.textContent); \
                 app.textContent = 'Scripted'; \
                 app.setAttribute('data-after', app.textContent); \
                 const h = document.createElement('h2'); \
                 h.textContent = 'Inserted'; \
                 document.body.appendChild(h); \
                 app.id = 'main';",
            )
            .expect("page script runs");
        let arena = handle.borrow();
        assert_eq!(arena.reflected_id(app), "main");
        assert_eq!(arena.get_attribute(app, "data-before"), Some("Original"));
        assert_eq!(arena.get_attribute(app, "data-after"), Some("Scripted"));
        assert_eq!(text_content_of(&arena, app), "Scripted");
        let headings = arena.descendants_by_tag(arena.root, "h2");
        assert_eq!(headings.len(), 1);
        assert_eq!(text_content_of(&arena, headings[0]), "Inserted");
        assert_eq!(arena.get_parent(headings[0]), Some(body));
    }

    #[test]
    fn lifecycle_listeners_fire_through_dispatch() {
        let (handle, app, _body) = sample_page();
        let listeners = new_listener_registry();
        let mut vortex = Vortex::new();
        vortex.init().unwrap();
        let (document, window) = vortex.attach_page_dom(Rc::clone(&handle), Rc::clone(&listeners));
        vortex
            .execute(
                "document.addEventListener('DOMContentLoaded', () => { \
                     document.getElementById('app').textContent = 'Ready'; \
                 }); \
                 window.addEventListener('load', () => { \
                     document.getElementById('app').textContent = 'Loaded'; \
                 });",
            )
            .expect("listener scripts run");
        assert_eq!(
            dispatch_page_event(
                &mut vortex,
                &listeners,
                "document",
                "DOMContentLoaded",
                &document
            )
            .unwrap(),
            1
        );
        assert_eq!(text_content_of(&handle.borrow(), app), "Ready");
        // 'load' listeners live on window, not document.
        assert_eq!(
            dispatch_page_event(&mut vortex, &listeners, "document", "load", &document).unwrap(),
            0
        );
        assert_eq!(
            dispatch_page_event(&mut vortex, &listeners, "window", "load", &window).unwrap(),
            1
        );
        assert_eq!(text_content_of(&handle.borrow(), app), "Loaded");
    }

    #[test]
    fn get_elements_by_tag_name_returns_live_items() {
        let (handle, app, _body) = sample_page();
        let listeners = new_listener_registry();
        let mut vortex = Vortex::new();
        vortex.init().unwrap();
        vortex.attach_page_dom(Rc::clone(&handle), listeners);
        vortex
            .execute(
                "const divs = document.getElementsByTagName('div'); \
                 divs[0].textContent = 'ByTag';",
            )
            .expect("tag query script runs");
        assert_eq!(text_content_of(&handle.borrow(), app), "ByTag");
    }
}
