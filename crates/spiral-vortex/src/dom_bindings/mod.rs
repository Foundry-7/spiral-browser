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

mod html_fragment;
mod selector;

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

/// Identity cache for live node objects (review fix round
/// 1): one JS object per arena node per page, so repeated
/// lookups return the identical object (`===`) and building
/// a node never recurses into its subtree. Created per
/// `install_page_dom`, threaded through the builders.
pub(crate) type PageNodeCache = Rc<RefCell<std::collections::HashMap<NodeId, JsValue>>>;

/// A fresh, empty listener registry.
pub fn new_listener_registry() -> PageListeners {
    Rc::new(RefCell::new(Vec::new()))
}

fn dom_type_error(message: impl Into<String>) -> FlowError {
    type_error_pub(message.into())
}

fn map_dom_error(err: impl std::fmt::Debug) -> FlowError {
    dom_type_error(format!("{err:?}"))
}

/// The arena id a live node object carries in its internal slot, if any.
fn node_id_of(value: &JsValue) -> Option<NodeId> {
    let obj = match value {
        JsValue::Object(obj) | JsValue::Function(obj) => obj,
        _ => return None,
    };
    obj.node_id()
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
/// text/comment nodes), in document order, iteratively.
fn collect_text_into(dom: &Dom, id: NodeId, out: &mut String) {
    let mut stack = vec![id];
    while let Some(cur) = stack.pop() {
        match dom.node_kind(cur) {
            Some(NodeKind::Text) => {
                if let Some(text) = dom.get_text(cur) {
                    out.push_str(&text.content);
                }
            }
            Some(NodeKind::Comment) => {
                if let Some(spiral_dom::Node::Comment(comment)) = dom.get_node(cur) {
                    out.push_str(&comment.content);
                }
            }
            _ => {}
        }
        if let Some(children) = dom.get_children(cur) {
            for child in children.into_iter().rev() {
                stack.push(child);
            }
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
/// the live tree, iterative).
fn find_element_by_id(dom: &Dom, sought: &str) -> Option<NodeId> {
    dom.descendants(dom.root)
        .map(|(id, _)| id)
        .find(|&id| dom.get_tag(id).is_some() && dom.reflected_id(id) == sought)
}

/// All element descendants of `id` in document order
/// (the `*` query behind `getElementsByTagName`, iterative).
fn all_elements(dom: &Dom, id: NodeId, out: &mut Vec<NodeId>) {
    for (nid, _) in dom.descendants(id) {
        if nid != id && dom.get_tag(nid).is_some() {
            out.push(nid);
        }
    }
}

fn define_node_id(obj: &JsObject, id: NodeId) {
    obj.set_node_id(Some(id));
}

#[derive(Clone, Copy)]
enum Reflected {
    Id,
    ClassName,
    Hidden,
    Title,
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
/// `className` / `hidden` / element `title`) for `id`.
fn make_reflected_accessor(
    interp: &mut Interpreter,
    dom: &PageDom,
    id: NodeId,
    which: Reflected,
) -> (JsValue, JsValue) {
    let (get_name, set_name) = match which {
        Reflected::Id => ("get id", "set id"),
        Reflected::ClassName => ("get className", "set className"),
        Reflected::Hidden => ("get hidden", "set hidden"),
        Reflected::Title => ("get title", "set title"),
    };
    let dom_get = Rc::clone(dom);
    let getter = interp.make_native(get_name, 0, move |_interp, _this, _args, _new| {
        let arena = dom_get.borrow();
        let value = match which {
            Reflected::Id => JsValue::String(arena.reflected_id(id)),
            Reflected::ClassName => JsValue::String(arena.reflected_class_name(id)),
            Reflected::Hidden => JsValue::Bool(arena.reflected_hidden(id)),
            Reflected::Title => JsValue::String(arena.reflected_title(id)),
        };
        Ok(value)
    });
    let dom_set = Rc::clone(dom);
    let setter = interp.make_native(set_name, 1, move |interp, _this, args, _new| {
        let value = args.first().cloned().unwrap_or(JsValue::Undefined);
        let mut arena = dom_set.borrow_mut();
        let result = match which {
            Reflected::Id => {
                let text = text_value_string(interp, &value)?;
                arena.set_reflected_id(id, &text)
            }
            Reflected::ClassName => {
                let text = text_value_string(interp, &value)?;
                arena.set_reflected_class_name(id, &text)
            }
            Reflected::Hidden => {
                // IDL boolean conversion (subset): JS truthiness.
                let flag = match &value {
                    JsValue::Bool(flag) => *flag,
                    JsValue::Null | JsValue::Undefined => false,
                    JsValue::Number(n) => *n != 0.0 && !n.is_nan(),
                    JsValue::String(text) => !text.is_empty(),
                    _ => true,
                };
                arena.set_reflected_hidden(id, flag)
            }
            Reflected::Title => {
                let text = text_value_string(interp, &value)?;
                arena.set_reflected_string(id, "title", &text)
            }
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
        let mut registry = registry.borrow_mut();
        // Spec de-duplication: the same (target, type,
        // callback) registers once.
        let duplicate = registry.iter().any(|entry| {
            entry.target == target && entry.ty == ty && same_callable(&entry.callback, &callback)
        });
        if !duplicate {
            registry.push(ListenerEntry {
                target: target.clone(),
                ty,
                callback,
            });
        }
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
            // Unlike addEventListener, a missing callback
            // is a TypeError, not "remove everything"
            // (WebIDL required argument).
            let Some(callback) = args.get(1).cloned() else {
                return Err(dom_type_error("removeEventListener requires a callback"));
            };
            registry.borrow_mut().retain(|entry| {
                !(entry.target == target
                    && entry.ty == ty
                    && same_callable(&entry.callback, &callback))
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

/// `insertBefore(newNode, referenceNode)` for element/fragment `parent`.
fn make_insert_before(interp: &mut Interpreter, dom: &PageDom, parent: NodeId) -> JsValue {
    let arena = Rc::clone(dom);
    interp.make_native("insertBefore", 2, move |_interp, _this, args, _new| {
        let new_arg = args.first().cloned().unwrap_or(JsValue::Undefined);
        let new_id = node_id_of(&new_arg)
            .ok_or_else(|| dom_type_error("insertBefore first argument is not a DOM node"))?;
        let ref_id = match args.get(1) {
            None | Some(JsValue::Null | JsValue::Undefined) => None,
            Some(other) => Some(node_id_of(other).ok_or_else(|| {
                dom_type_error("insertBefore reference argument is not a DOM node")
            })?),
        };
        arena
            .borrow_mut()
            .insert_before(parent, new_id, ref_id)
            .map_err(map_dom_error)?;
        Ok(new_arg)
    })
}

/// `replaceChild(newChild, oldChild)` for element/fragment `parent`.
fn make_replace_child(interp: &mut Interpreter, dom: &PageDom, parent: NodeId) -> JsValue {
    let arena = Rc::clone(dom);
    interp.make_native("replaceChild", 2, move |_interp, _this, args, _new| {
        let new_arg = args.first().cloned().unwrap_or(JsValue::Undefined);
        let old_arg = args.get(1).cloned().unwrap_or(JsValue::Undefined);
        let new_id = node_id_of(&new_arg)
            .ok_or_else(|| dom_type_error("replaceChild first argument is not a DOM node"))?;
        let old_id = node_id_of(&old_arg)
            .ok_or_else(|| dom_type_error("replaceChild second argument is not a DOM node"))?;
        arena
            .borrow_mut()
            .replace_child(parent, new_id, old_id)
            .map_err(map_dom_error)?;
        Ok(old_arg)
    })
}

/// `cloneNode(deep)` for any DOM node.
fn make_clone_node(
    interp: &mut Interpreter,
    dom: &PageDom,
    listeners: &PageListeners,
    cache: &PageNodeCache,
    id: NodeId,
) -> JsValue {
    let arena = Rc::clone(dom);
    let listeners = Rc::clone(listeners);
    let cache = Rc::clone(cache);
    interp.make_native("cloneNode", 1, move |interp, _this, args, _new| {
        let deep = matches!(args.first(), Some(JsValue::Bool(true)));
        let cloned_id = arena
            .borrow_mut()
            .clone_node(id, deep)
            .map_err(map_dom_error)?;
        Ok(live_node_value(interp, &arena, &listeners, &cache, cloned_id).unwrap_or(JsValue::Null))
    })
}

/// `querySelector(selectors)` scoped to `root`.
fn make_query_selector(
    interp: &mut Interpreter,
    dom: &PageDom,
    listeners: &PageListeners,
    cache: &PageNodeCache,
    root: NodeId,
) -> JsValue {
    let arena = Rc::clone(dom);
    let listeners = Rc::clone(listeners);
    let cache = Rc::clone(cache);
    interp.make_native("querySelector", 1, move |interp, _this, args, _new| {
        let sel = arg_string(interp, &args, 0)?;
        let found = {
            let dom_ref = arena.borrow();
            selector::query_selector(&dom_ref, root, &sel).map_err(syntax_error_pub)?
        };
        Ok(found
            .and_then(|nid| live_node_value(interp, &arena, &listeners, &cache, nid))
            .unwrap_or(JsValue::Null))
    })
}

/// `querySelectorAll(selectors)` scoped to `root` (static NodeList snapshot).
fn make_query_selector_all(
    interp: &mut Interpreter,
    dom: &PageDom,
    listeners: &PageListeners,
    cache: &PageNodeCache,
    root: NodeId,
) -> JsValue {
    let arena = Rc::clone(dom);
    let listeners = Rc::clone(listeners);
    let cache = Rc::clone(cache);
    interp.make_native("querySelectorAll", 1, move |interp, _this, args, _new| {
        let sel = arg_string(interp, &args, 0)?;
        let ids = {
            let dom_ref = arena.borrow();
            selector::query_selector_all(&dom_ref, root, &sel).map_err(syntax_error_pub)?
        };
        Ok(JsValue::Object(make_live_collection(
            interp, &arena, &listeners, &cache, "NodeList", ids,
        )))
    })
}

/// Live `innerHTML` accessor pair for element `id`.
fn make_inner_html_accessor(
    interp: &mut Interpreter,
    dom: &PageDom,
    id: NodeId,
) -> (JsValue, JsValue) {
    let dom_get = Rc::clone(dom);
    let getter = interp.make_native("get innerHTML", 0, move |_interp, _this, _args, _new| {
        let arena = dom_get.borrow();
        Ok(JsValue::String(html_fragment::serialize_inner_html(
            &arena, id,
        )))
    });
    let dom_set = Rc::clone(dom);
    let setter = interp.make_native("set innerHTML", 1, move |interp, _this, args, _new| {
        let html = arg_string(interp, &args, 0)?;
        let mut arena = dom_set.borrow_mut();
        html_fragment::set_inner_html(&mut arena, id, &html).map_err(dom_type_error)?;
        Ok(JsValue::Undefined)
    });
    (getter, setter)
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

type CollectionResolver = Rc<dyn Fn(&Dom) -> Vec<NodeId>>;

/// A live Proxy-backed `NodeList`/`HTMLCollection` whose
/// `length`, `item(i)`, and indexed `[i]` properties re-resolve
/// against the live DOM on every access.
fn make_dynamic_collection(
    interp: &mut Interpreter,
    dom: &PageDom,
    listeners: &PageListeners,
    cache: &PageNodeCache,
    class: &'static str,
    resolver: CollectionResolver,
) -> JsObject {
    let target = JsObject::new(class);
    let dom_item = Rc::clone(dom);
    let listeners_item = Rc::clone(listeners);
    let cache_item = Rc::clone(cache);
    let res_item = Rc::clone(&resolver);
    let item_fn = interp.make_native("item", 1, move |interp, _this, args, _new| {
        let idx = match args.first() {
            Some(JsValue::Number(n)) if *n >= 0.0 => *n as usize,
            _ => 0,
        };
        let found = {
            let arena = dom_item.borrow();
            res_item(&arena).get(idx).copied()
        };
        Ok(found
            .and_then(|id| live_node_value(interp, &dom_item, &listeners_item, &cache_item, id))
            .unwrap_or(JsValue::Null))
    });
    target.set("item", item_fn.clone());

    let handler = JsObject::new("Object");
    let dom_get = Rc::clone(dom);
    let listeners_get = Rc::clone(listeners);
    let cache_get = Rc::clone(cache);
    let res_get = resolver;
    let get_trap = interp.make_native("get", 3, move |interp, _this, args, _new| {
        let prop = arg_string(interp, &args, 1)?;
        if prop == "length" {
            let len = res_get(&dom_get.borrow()).len();
            return Ok(JsValue::Number(len as f64));
        }
        if prop == "item" {
            return Ok(item_fn.clone());
        }
        if let Ok(idx) = prop.parse::<usize>() {
            let found = {
                let arena = dom_get.borrow();
                res_get(&arena).get(idx).copied()
            };
            return Ok(found
                .and_then(|id| live_node_value(interp, &dom_get, &listeners_get, &cache_get, id))
                .unwrap_or(JsValue::Undefined));
        }
        Ok(JsValue::Undefined)
    });
    handler.set("get", get_trap);

    let proxy = JsObject::new(class);
    proxy.set_proxy(crate::value::object::ProxySlot {
        target: JsValue::Object(target),
        handler: JsValue::Object(handler),
    });
    proxy
}

/// An indexed collection object (`length` + `0..n`) whose
/// items are live node objects, collected at call time
/// (for static `querySelectorAll` NodeLists).
fn make_live_collection(
    interp: &mut Interpreter,
    dom: &PageDom,
    listeners: &PageListeners,
    cache: &PageNodeCache,
    class: &'static str,
    ids: Vec<NodeId>,
) -> JsObject {
    let obj = JsObject::new(class);
    let mut count = 0usize;
    for id in ids {
        if let Some(item) = live_node_value(interp, dom, listeners, cache, id) {
            obj.set(count.to_string(), item);
            count += 1;
        }
    }
    obj.set("length", JsValue::Number(count as f64));
    obj
}

/// Shallow element object: the reflected scalar props and
/// shallow collection views from `builtins::dom`, but NOT
/// `childNodes`/`children` — the recursive snapshot builder
/// costs exponential time in nesting depth (review round
/// 1), so live nodes build shallow and expose children
/// through lazy accessors instead. `id`/`className`/
/// `hidden`/`title` data props are likewise left to the
/// live accessors `enrich_node` defines.
fn shallow_element_object(arena: &Dom, id: NodeId) -> Option<JsObject> {
    let tag = arena.get_tag(id)?.to_string();
    let obj = JsObject::new("Element");
    obj.set("tagName", JsValue::String(tag.to_uppercase()));
    obj.set("localName", JsValue::String(tag));
    obj.set(
        "tabIndex",
        JsValue::Number(arena.reflected_tabindex(id) as f64),
    );
    obj.set(
        "contentEditable",
        JsValue::String(arena.reflected_content_editable(id)),
    );
    obj.set("inert", JsValue::Bool(arena.reflected_inert(id)));
    obj.set(
        "popover",
        if arena.has_attribute(id, "popover") {
            JsValue::String(arena.reflected_popover(id))
        } else {
            JsValue::Null
        },
    );
    obj.set("lang", JsValue::String(arena.reflected_string(id, "lang")));
    obj.set(
        "dir",
        JsValue::String(match arena.get_attribute(id, "dir") {
            Some(v) if v.eq_ignore_ascii_case("rtl") => "rtl".to_string(),
            Some(v) if v.eq_ignore_ascii_case("auto") => "auto".to_string(),
            _ => "ltr".to_string(),
        }),
    );
    // `classList`/`attributes`/`dataset` are getter-only
    // accessors defined by `enrich_node` (review round 2):
    // each read builds a fresh view of the current
    // attributes instead of freezing one at build time.
    Some(obj)
}

/// Shallow JS object for any arena node (see
/// `shallow_element_object`): no subtree walking.
fn shallow_node_object(arena: &Dom, id: NodeId) -> Option<JsValue> {
    match arena.node_kind(id)? {
        NodeKind::Element => Some(JsValue::Object(shallow_element_object(arena, id)?)),
        NodeKind::Text => {
            let obj = JsObject::new("Text");
            obj.set(
                "data",
                JsValue::String(
                    arena
                        .get_text(id)
                        .map(|text| text.content.clone())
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
                    arena
                        .get_node(id)
                        .and_then(|node| match node {
                            spiral_dom::Node::Comment(comment) => Some(comment.content.clone()),
                            _ => None,
                        })
                        .unwrap_or_default(),
                ),
            );
            Some(JsValue::Object(obj))
        }
        NodeKind::DocumentFragment => Some(JsValue::Object(JsObject::new("DocumentFragment"))),
        NodeKind::DocumentType => dom::create_document_type_object(id, arena).map(JsValue::Object),
        NodeKind::Document => None,
    }
}

/// The live JS object for arena node `id`, from the
/// per-page identity cache: built shallow on first use
/// (never recursing into children), then enriched with
/// its arena id, live accessors, and mutating methods.
/// Repeated lookups return the identical object.
/// `None` for unknown ids and the document root.
pub(crate) fn live_node_value(
    interp: &mut Interpreter,
    dom: &PageDom,
    listeners: &PageListeners,
    cache: &PageNodeCache,
    id: NodeId,
) -> Option<JsValue> {
    if let Some(cached) = cache.borrow().get(&id) {
        return Some(cached.clone());
    }
    let built = {
        let arena = dom.borrow();
        shallow_node_object(&arena, id)?
    };
    let JsValue::Object(obj) = &built else {
        return Some(built);
    };
    enrich_node(interp, obj, dom, listeners, cache, id);
    cache.borrow_mut().insert(id, built.clone());
    Some(built)
}

/// Live `childNodes`/`children` getter: returns a Proxy-backed
/// collection that re-resolves against the DOM on every read.
fn make_child_collection_accessor(
    interp: &mut Interpreter,
    dom: &PageDom,
    listeners: &PageListeners,
    cache: &PageNodeCache,
    id: NodeId,
    children_only: bool,
) -> JsValue {
    let arena = Rc::clone(dom);
    let listeners = Rc::clone(listeners);
    let cache = Rc::clone(cache);
    let name = if children_only {
        "get children"
    } else {
        "get childNodes"
    };
    interp.make_native(name, 0, move |interp, _this, _args, _new| {
        let class = if children_only {
            "HTMLCollection"
        } else {
            "NodeList"
        };
        let resolver: CollectionResolver = if children_only {
            Rc::new(move |a: &Dom| a.element_children(id).resolve(a))
        } else {
            Rc::new(move |a: &Dom| a.child_node_list(id).resolve(a))
        };
        Ok(JsValue::Object(make_dynamic_collection(
            interp, &arena, &listeners, &cache, class, resolver,
        )))
    })
}

/// Fresh `classList` view per read (review round 2).
fn make_class_list_accessor(interp: &mut Interpreter, page_dom: &PageDom, id: NodeId) -> JsValue {
    let handle = Rc::clone(page_dom);
    interp.make_native("get classList", 0, move |_interp, _this, _args, _new| {
        let arena = handle.borrow();
        let list = arena.class_token_list(id);
        Ok(JsValue::Object(dom::create_dom_token_list_object(
            &list, &arena,
        )))
    })
}

/// Fresh `attributes` NamedNodeMap per read (review round 2).
fn make_attributes_accessor(interp: &mut Interpreter, page_dom: &PageDom, id: NodeId) -> JsValue {
    let handle = Rc::clone(page_dom);
    interp.make_native("get attributes", 0, move |_interp, _this, _args, _new| {
        let arena = handle.borrow();
        Ok(match arena.named_node_map(id) {
            Some(map) => JsValue::Object(dom::create_named_node_map_object(&map)),
            None => JsValue::Null,
        })
    })
}

/// Fresh `dataset` DOMStringMap per read (review round 2).
fn make_dataset_accessor(interp: &mut Interpreter, page_dom: &PageDom, id: NodeId) -> JsValue {
    let handle = Rc::clone(page_dom);
    interp.make_native("get dataset", 0, move |_interp, _this, _args, _new| {
        let arena = handle.borrow();
        Ok(JsValue::Object(dom::create_dataset_object(id, &arena)))
    })
}

fn enrich_node(
    interp: &mut Interpreter,
    obj: &JsObject,
    dom: &PageDom,
    listeners: &PageListeners,
    cache: &PageNodeCache,
    id: NodeId,
) {
    define_node_id(obj, id);
    let kind = dom.borrow().node_kind(id);
    match kind {
        Some(NodeKind::Text) => {
            obj.set(
                "cloneNode",
                make_clone_node(interp, dom, listeners, cache, id),
            );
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
            obj.set(
                "cloneNode",
                make_clone_node(interp, dom, listeners, cache, id),
            );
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
            obj.set("insertBefore", make_insert_before(interp, dom, id));
            obj.set("replaceChild", make_replace_child(interp, dom, id));
            obj.set(
                "cloneNode",
                make_clone_node(interp, dom, listeners, cache, id),
            );
            obj.set(
                "querySelector",
                make_query_selector(interp, dom, listeners, cache, id),
            );
            obj.set(
                "querySelectorAll",
                make_query_selector_all(interp, dom, listeners, cache, id),
            );
            obj.set(
                "addEventListener",
                make_add_event_listener(interp, format!("node:{id}"), listeners),
            );
            obj.set(
                "removeEventListener",
                make_remove_event_listener(interp, format!("node:{id}"), listeners),
            );
            // Lazy child collections: resolved and built
            // (from the identity cache) only when read, so
            // neither building this node nor holding it
            // walks the subtree, and reads observe later
            // mutations.
            let child_nodes =
                make_child_collection_accessor(interp, dom, listeners, cache, id, false);
            obj.define_descriptor(
                "childNodes",
                PropDesc::accessor(Some(child_nodes), None, true, true),
            );
            let children = make_child_collection_accessor(interp, dom, listeners, cache, id, true);
            obj.define_descriptor(
                "children",
                PropDesc::accessor(Some(children), None, true, true),
            );
            if kind == Some(NodeKind::Element) {
                let (get, set) = make_reflected_accessor(interp, dom, id, Reflected::Id);
                obj.define_descriptor("id", PropDesc::accessor(Some(get), Some(set), true, true));
                let (get, set) = make_reflected_accessor(interp, dom, id, Reflected::ClassName);
                obj.define_descriptor(
                    "className",
                    PropDesc::accessor(Some(get), Some(set), true, true),
                );
                let (get, set) = make_reflected_accessor(interp, dom, id, Reflected::Hidden);
                obj.define_descriptor(
                    "hidden",
                    PropDesc::accessor(Some(get), Some(set), true, true),
                );
                let (get, set) = make_reflected_accessor(interp, dom, id, Reflected::Title);
                obj.define_descriptor(
                    "title",
                    PropDesc::accessor(Some(get), Some(set), true, true),
                );
                // Fresh views per read (review round 2).
                obj.define_descriptor(
                    "classList",
                    PropDesc::accessor(
                        Some(make_class_list_accessor(interp, dom, id)),
                        None,
                        true,
                        true,
                    ),
                );
                obj.define_descriptor(
                    "attributes",
                    PropDesc::accessor(
                        Some(make_attributes_accessor(interp, dom, id)),
                        None,
                        true,
                        true,
                    ),
                );
                obj.define_descriptor(
                    "dataset",
                    PropDesc::accessor(
                        Some(make_dataset_accessor(interp, dom, id)),
                        None,
                        true,
                        true,
                    ),
                );
                obj.set("setAttribute", make_set_attribute(interp, dom, id));
                obj.set("getAttribute", make_get_attribute(interp, dom, id));
                obj.set("hasAttribute", make_has_attribute(interp, dom, id));
                obj.set("removeAttribute", make_remove_attribute(interp, dom, id));
                let (ih_get, ih_set) = make_inner_html_accessor(interp, dom, id);
                obj.define_descriptor(
                    "innerHTML",
                    PropDesc::accessor(Some(ih_get), Some(ih_set), true, true),
                );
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
    cache: &PageNodeCache,
) {
    define_node_id(doc, dom.borrow().root);
    let root_id = dom.borrow().root;
    let child_nodes = make_child_collection_accessor(interp, dom, listeners, cache, root_id, false);
    doc.define_descriptor(
        "childNodes",
        PropDesc::accessor(Some(child_nodes), None, true, true),
    );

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
            .and_then(|id| live_node_value(interp, dom, listeners, cache, id))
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
        body.and_then(|id| live_node_value(interp, dom, listeners, cache, id))
            .unwrap_or(JsValue::Null),
    );

    let (get, set) = make_title_accessor(interp, dom);
    doc.define_descriptor(
        "title",
        PropDesc::accessor(Some(get), Some(set), true, true),
    );

    let dom_lookup = Rc::clone(dom);
    let listeners_lookup = Rc::clone(listeners);
    let cache_lookup = Rc::clone(cache);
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
            .and_then(|id| {
                live_node_value(interp, &dom_lookup, &listeners_lookup, &cache_lookup, id)
            })
            .unwrap_or(JsValue::Null))
    });
    doc.set("getElementById", get_by_id);

    let dom_tags = Rc::clone(dom);
    let listeners_tags = Rc::clone(listeners);
    let cache_tags = Rc::clone(cache);
    let get_by_tag = interp.make_native(
        "getElementsByTagName",
        1,
        move |interp, _this, args, _new| {
            let tag = arg_string(interp, &args, 0)?;
            let resolver: CollectionResolver = if tag == "*" {
                Rc::new(move |arena: &Dom| {
                    let mut all = Vec::new();
                    all_elements(arena, arena.root, &mut all);
                    all
                })
            } else {
                Rc::new(move |arena: &Dom| arena.descendants_by_tag(arena.root, &tag))
            };
            Ok(JsValue::Object(make_dynamic_collection(
                interp,
                &dom_tags,
                &listeners_tags,
                &cache_tags,
                "HTMLCollection",
                resolver,
            )))
        },
    );
    doc.set("getElementsByTagName", get_by_tag);

    let root_id = dom.borrow().root;
    doc.set(
        "querySelector",
        make_query_selector(interp, dom, listeners, cache, root_id),
    );
    doc.set(
        "querySelectorAll",
        make_query_selector_all(interp, dom, listeners, cache, root_id),
    );

    let dom_create = Rc::clone(dom);
    let listeners_create = Rc::clone(listeners);
    let cache_create = Rc::clone(cache);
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
                live_node_value(interp, &dom_create, &listeners_create, &cache_create, id)
                    .unwrap_or(JsValue::Null),
            )
        });
    doc.set("createElement", create_element);

    let dom_text = Rc::clone(dom);
    let listeners_text = Rc::clone(listeners);
    let cache_text = Rc::clone(cache);
    let create_text_node =
        interp.make_native("createTextNode", 1, move |interp, _this, args, _new| {
            let text = arg_string(interp, &args, 0)?;
            let id = dom_text.borrow_mut().create_text(&text);
            Ok(
                live_node_value(interp, &dom_text, &listeners_text, &cache_text, id)
                    .unwrap_or(JsValue::Null),
            )
        });
    doc.set("createTextNode", create_text_node);

    let dom_fragment = Rc::clone(dom);
    let listeners_fragment = Rc::clone(listeners);
    let cache_fragment = Rc::clone(cache);
    let create_fragment = interp.make_native(
        "createDocumentFragment",
        0,
        move |interp, _this, _args, _new| {
            let id = dom_fragment.borrow_mut().create_document_fragment();
            Ok(live_node_value(
                interp,
                &dom_fragment,
                &listeners_fragment,
                &cache_fragment,
                id,
            )
            .unwrap_or(JsValue::Null))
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
/// `(document, window, node cache)` values for host-side event
/// dispatch ([`dispatch_page_event`]) and live-node lookup.
/// Called once per navigation on a fresh runtime.
pub(crate) fn install_page_dom(
    interp: &mut Interpreter,
    dom: PageDom,
    listeners: PageListeners,
) -> (JsValue, JsValue, PageNodeCache) {
    // Shallow document object (review round 1): the
    // snapshot `create_document_object` recurses through
    // the whole subtree building frozen child collections
    // — exponential in nesting depth. `enrich_document`
    // replaces the placeholders with live values.
    let doc_obj = JsObject::new("Document");
    let doctype = {
        let arena = dom.borrow();
        arena
            .doctype_id()
            .and_then(|id| dom::create_document_type_object(id, &arena))
            .map_or(JsValue::Null, JsValue::Object)
    };
    doc_obj.set("doctype", doctype);
    doc_obj.set("documentElement", JsValue::Null);
    doc_obj.set("childNodes", JsValue::Null);
    let cache: PageNodeCache = Rc::new(RefCell::new(std::collections::HashMap::new()));
    enrich_document(interp, &doc_obj, &dom, &listeners, &cache);
    let document = JsValue::Object(doc_obj);

    let window = interp.global_object();
    if let Some(window_obj) = window.as_object() {
        window_obj.set("length", JsValue::Number(0.0));
        window_obj.set("document", document.clone());
        window_obj.set("window", window.clone());
        window_obj.set("self", window.clone());
        // Bare `addEventListener` in page scope registers on
        // the window (review round 2); `window.addEventListener`
        // is the same native value.
        let add_listener = make_add_event_listener(interp, "window".to_string(), &listeners);
        window_obj.set("addEventListener", add_listener.clone());
        interp.define_global("addEventListener", add_listener);
        window_obj.set(
            "removeEventListener",
            make_remove_event_listener(interp, "window".to_string(), &listeners),
        );
    }

    interp.define_global("document", document.clone());
    interp.define_global("window", window.clone());
    interp.define_global("self", window.clone());
    (document, window, cache)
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
    dispatch_page_event_with_current_target(
        vortex,
        listeners,
        target,
        ty,
        target_value,
        target_value,
    )
}

/// Dispatch one event to the listeners registered for
/// `target` with separate `event.target` and
/// `event.currentTarget` values: the click bubble uses the
/// hit node as the target and each ancestor wrapper as the
/// current target. `this` binds to the current target, as
/// in [`dispatch_page_event`].
pub fn dispatch_page_event_with_current_target(
    vortex: &mut Vortex,
    listeners: &PageListeners,
    target: &str,
    ty: &str,
    event_target: &JsValue,
    current_target: &JsValue,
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
        event.set("target", event_target.clone());
        event.set("currentTarget", current_target.clone());
        event.set(
            "bubbles",
            JsValue::Bool(target == "document" || target.starts_with("node:")),
        );
        if let Err(err) = vortex.call_value(
            callback,
            current_target.clone(),
            vec![JsValue::Object(event)],
        ) {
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
        assert_eq!(doc.class(), "Document");
        let JsValue::Object(doctype) = doc.get("doctype").expect("doctype") else {
            panic!("doctype must be an object");
        };
        assert_eq!(doctype.class(), "DocumentType");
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
        assert_eq!(window.class(), "Window");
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
    fn dispatch_page_event_with_current_target_distinguishes_target_and_bubble() {
        let (handle, app, body) = sample_page();
        let listeners = new_listener_registry();
        let mut vortex = Vortex::new();
        vortex.init().unwrap();
        vortex.attach_page_dom(Rc::clone(&handle), Rc::clone(&listeners));
        vortex
            .execute(
                "document.body.id = 'page'; \
                 document.getElementById('app').addEventListener('click', function(event) { \
                     globalThis.__app = event.target.id + '>' + event.currentTarget.id + ':' \
                         + (event.target === event.currentTarget) + ':' \
                         + (this === event.currentTarget); \
                 }); \
                 document.body.addEventListener('click', function(event) { \
                     globalThis.__body = event.target.id + '>' + event.currentTarget.id + ':' \
                         + (event.target === event.currentTarget) + ':' \
                         + (this === event.currentTarget); \
                 });",
            )
            .expect("listener scripts run");
        let app_value = vortex.live_node(app).expect("app wrapper");
        let body_value = vortex.live_node(body).expect("body wrapper");
        assert_eq!(
            dispatch_page_event_with_current_target(
                &mut vortex,
                &listeners,
                &format!("node:{app}"),
                "click",
                &app_value,
                &app_value,
            )
            .unwrap(),
            1
        );
        assert_eq!(
            dispatch_page_event_with_current_target(
                &mut vortex,
                &listeners,
                &format!("node:{body}"),
                "click",
                &app_value,
                &body_value,
            )
            .unwrap(),
            1
        );
        assert_eq!(
            vortex.execute("globalThis.__app").unwrap(),
            JsValue::String("app>app:true:true".to_string())
        );
        assert_eq!(
            vortex.execute("globalThis.__body").unwrap(),
            JsValue::String("app>page:false:true".to_string())
        );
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

    #[test]
    fn deep_and_wide_trees_attach_without_recursion() {
        // Review round 1 regression: building live objects
        // through the recursive snapshot builder cost
        // ~depth·2^depth. A 300-deep chain (and a 300-wide
        // sibling list) must attach and resolve by id
        // immediately, with identical objects per lookup.
        let mut dom = Dom::new();
        let html = dom.create_element("html");
        let body = dom.create_element("body");
        dom.append_child(html, body).unwrap();
        dom.append_child(dom.root, html).unwrap();
        let mut parent = body;
        let mut deepest = body;
        for _ in 0..300 {
            let div = dom.create_element("div");
            dom.append_child(parent, div).unwrap();
            parent = div;
            deepest = div;
        }
        dom.set_attribute(deepest, "id", "deep").unwrap();
        for _ in 0..300 {
            let span = dom.create_element("span");
            dom.append_child(body, span).unwrap();
        }
        let handle: PageDom = Rc::new(RefCell::new(dom));
        let listeners = new_listener_registry();
        let mut vortex = Vortex::new();
        vortex.init().unwrap();
        vortex.attach_page_dom(Rc::clone(&handle), listeners);
        let same = vortex
            .execute("document.getElementById('deep') === document.getElementById('deep')")
            .unwrap();
        assert_eq!(same, JsValue::Bool(true), "one cached object per node");
        vortex
            .execute("document.getElementById('deep').textContent = 'Bottom';")
            .unwrap();
        assert_eq!(text_content_of(&handle.borrow(), deepest), "Bottom");
        // Wide side: the lazy children collection builds
        // all siblings on access, in linear time.
        let wide = vortex
            .execute("document.body.children.length + document.getElementsByTagName('span').length")
            .unwrap();
        // body children = 300 spans + 1 div chain head = 301;
        // spans = 300.
        assert_eq!(wide, JsValue::Number(601.0));
    }

    #[test]
    fn child_collections_observe_mutations() {
        // Lazy accessors (review round 1): removing via a
        // freshly-read childNodes each pass must terminate
        // and empty the element.
        let (handle, app, _body) = sample_page();
        let listeners = new_listener_registry();
        let mut vortex = Vortex::new();
        vortex.init().unwrap();
        vortex.attach_page_dom(Rc::clone(&handle), listeners);
        vortex
            .execute(
                "const app = document.getElementById('app'); \
                 app.appendChild(document.createTextNode('two')); \
                 while (app.childNodes.length > 0) { \
                     app.removeChild(app.childNodes[0]); \
                 } \
                 app.textContent = 'Emptied'; \
                 app.hidden = true; \
                 app.title = 'Hint'; \
                 app.setAttribute('data-x', '1'); \
                 globalThis.__dx = app.dataset.x; \
                 app.setAttribute('class', 'alpha'); \
                 globalThis.__cl = app.classList[0];",
            )
            .expect("removal loop runs");
        // Fresh views per read (review round 2): dataset
        // and classList observe attributes set after the
        // node object was built.
        assert_eq!(
            vortex.execute("globalThis.__dx").unwrap(),
            JsValue::String("1".to_string())
        );
        assert_eq!(
            vortex.execute("globalThis.__cl").unwrap(),
            JsValue::String("alpha".to_string())
        );
        let arena = handle.borrow();
        assert_eq!(text_content_of(&arena, app), "Emptied");
        assert!(arena.reflected_hidden(app));
        assert_eq!(arena.reflected_title(app), "Hint");
    }

    #[test]
    fn appending_the_document_is_rejected() {
        // Review round 2: document carries the root id, so
        // without an explicit guard `d.appendChild(document)`
        // built a cyclic tree and later walks never ended.
        let (handle, app, _body) = sample_page();
        let listeners = new_listener_registry();
        let mut vortex = Vortex::new();
        vortex.init().unwrap();
        vortex.attach_page_dom(Rc::clone(&handle), listeners);
        vortex
            .execute(
                "globalThis.__ok = 'no'; \
                 const d = document.createElement('div'); \
                 try { d.appendChild(document); } catch (e) { globalThis.__ok = 'yes'; }",
            )
            .expect("append attempt runs");
        assert_eq!(
            vortex.execute("globalThis.__ok").unwrap(),
            JsValue::String("yes".to_string())
        );
        // The tree is still walkable afterwards.
        assert_eq!(text_content_of(&handle.borrow(), app), "Original");
    }

    #[test]
    fn dom_depth_internal_slot_window_identity_and_live_lists() {
        let (handle, _app, _body) = sample_page();
        let listeners = new_listener_registry();
        let mut vortex = Vortex::new();
        vortex.init().unwrap();
        vortex.attach_page_dom(Rc::clone(&handle), listeners);
        vortex
            .execute(
                "var varOnWindow = 42; \
                 window.propOnWindow = 'ok'; \
                 const app = document.getElementById('app'); \
                 globalThis.__sameWin = (window === globalThis) && (varOnWindow === 42) && (propOnWindow === 'ok'); \
                 globalThis.__noSlot = !('__spiralNodeId' in app) && Object.keys(app).indexOf('__spiralNodeId') === -1; \
                 const list = document.body.childNodes; \
                 const beforeLen = list.length; \
                 const span = document.createElement('span'); \
                 span.className = 'badge'; \
                 span.innerHTML = '<b>Hi</b>'; \
                 document.body.insertBefore(span, app); \
                 globalThis.__liveLen = (beforeLen === 1) && (list.length === 2) && (list[0] === span); \
                 const cloned = span.cloneNode(true); \
                 document.body.replaceChild(cloned, app); \
                 globalThis.__qs = document.querySelector('span.badge > b').textContent; \
                 globalThis.__qsa = document.querySelectorAll('span.badge').length;",
            )
            .expect("dom depth script runs");
        assert_eq!(
            vortex.execute("globalThis.__sameWin").unwrap(),
            JsValue::Bool(true)
        );
        assert_eq!(
            vortex.execute("globalThis.__noSlot").unwrap(),
            JsValue::Bool(true)
        );
        assert_eq!(
            vortex.execute("globalThis.__liveLen").unwrap(),
            JsValue::Bool(true)
        );
        assert_eq!(
            vortex.execute("globalThis.__qs").unwrap(),
            JsValue::String("Hi".to_string())
        );
        assert_eq!(
            vortex.execute("globalThis.__qsa").unwrap(),
            JsValue::Number(2.0)
        );
    }
}
