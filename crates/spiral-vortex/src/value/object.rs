//! JS object representation.
//!
//! Objects are shared references: cloning a `JsObject` copies the
//! `Rc` handle, not the property store, so every alias observes the
//! same mutations (ordinary JavaScript reference semantics, and the
//! identity that `===`, prototypes, Proxy targets and Promise state
//! rely on). Property storage is an insertion-ordered vector of
//! descriptors; `own_keys` applies the ECMAScript own-key ordering
//! (integer indices ascending, then string keys in creation order).
//!
//! Internal slots that are not JS properties live on the shared
//! inner record: the callable payload (user function, native index,
//! bound function, or class), Proxy target/handler, Promise state,
//! the boxed primitive of wrapper objects, and extensibility.

use crate::ast::expr::Expr;
use crate::ast::expr::Param;
use crate::ast::stmt::Stmt;
use crate::value::jsvalue::SymbolData;
use crate::value::JsValue;
use crate::vm::interpreter::{AsyncState, Environment};
use std::cell::RefCell;
use std::fmt;
use std::rc::Rc;

/// A property key: a string, or a Symbol value. Symbol keys are
/// first-class storage keys here (never encoded into strings),
/// so a user string can never collide with a symbol key.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum PropKey {
    /// An ordinary string key.
    Str(String),
    /// A Symbol key.
    Sym(SymbolData),
}

impl PropKey {
    /// The string form, for string keys.
    pub(crate) fn as_str(&self) -> Option<&str> {
        match self {
            PropKey::Str(s) => Some(s),
            PropKey::Sym(_) => None,
        }
    }

    /// The key as a JS value (for Proxy trap arguments and
    /// `Reflect.ownKeys` results).
    pub(crate) fn to_value(&self) -> JsValue {
        match self {
            PropKey::Str(s) => JsValue::String(s.clone()),
            PropKey::Sym(data) => JsValue::Symbol(data.clone()),
        }
    }

    /// A readable label for error messages.
    pub(crate) fn label(&self) -> String {
        match self {
            PropKey::Str(s) => s.clone(),
            PropKey::Sym(data) => data.to_display_string(),
        }
    }
}

impl From<&str> for PropKey {
    fn from(key: &str) -> Self {
        PropKey::Str(key.to_string())
    }
}

impl From<String> for PropKey {
    fn from(key: String) -> Self {
        PropKey::Str(key)
    }
}

impl From<&SymbolData> for PropKey {
    fn from(key: &SymbolData) -> Self {
        PropKey::Sym(key.clone())
    }
}

/// One own-property descriptor (data or accessor).
#[derive(Debug, Clone)]
pub(crate) struct PropDesc {
    kind: PropDescKind,
}

#[derive(Debug, Clone)]
enum PropDescKind {
    Data {
        value: JsValue,
        writable: bool,
        enumerable: bool,
        configurable: bool,
    },
    Accessor {
        get: Option<JsValue>,
        set: Option<JsValue>,
        enumerable: bool,
        configurable: bool,
    },
}

impl PropDesc {
    /// A plain writable, enumerable, configurable data property.
    pub(crate) fn data(value: JsValue) -> Self {
        Self::data_attrs(value, true, true, true)
    }

    /// A data property with explicit attributes.
    pub(crate) fn data_attrs(
        value: JsValue,
        writable: bool,
        enumerable: bool,
        configurable: bool,
    ) -> Self {
        Self {
            kind: PropDescKind::Data {
                value,
                writable,
                enumerable,
                configurable,
            },
        }
    }

    /// An accessor property with explicit attributes.
    pub(crate) fn accessor(
        get: Option<JsValue>,
        set: Option<JsValue>,
        enumerable: bool,
        configurable: bool,
    ) -> Self {
        Self {
            kind: PropDescKind::Accessor {
                get,
                set,
                enumerable,
                configurable,
            },
        }
    }

    pub(crate) fn is_enumerable(&self) -> bool {
        match &self.kind {
            PropDescKind::Data { enumerable, .. } => *enumerable,
            PropDescKind::Accessor { enumerable, .. } => *enumerable,
        }
    }

    pub(crate) fn is_configurable(&self) -> bool {
        match &self.kind {
            PropDescKind::Data { configurable, .. } => *configurable,
            PropDescKind::Accessor { configurable, .. } => *configurable,
        }
    }

    pub(crate) fn is_writable(&self) -> bool {
        matches!(&self.kind, PropDescKind::Data { writable: true, .. })
    }

    pub(crate) fn is_accessor(&self) -> bool {
        matches!(self.kind, PropDescKind::Accessor { .. })
    }

    /// The data value, if this is a data descriptor.
    pub(crate) fn data_value(&self) -> Option<JsValue> {
        match &self.kind {
            PropDescKind::Data { value, .. } => Some(value.clone()),
            PropDescKind::Accessor { .. } => None,
        }
    }

    pub(crate) fn getter(&self) -> Option<JsValue> {
        match &self.kind {
            PropDescKind::Accessor { get, .. } => get.clone(),
            PropDescKind::Data { .. } => None,
        }
    }

    pub(crate) fn setter(&self) -> Option<JsValue> {
        match &self.kind {
            PropDescKind::Accessor { set, .. } => set.clone(),
            PropDescKind::Data { .. } => None,
        }
    }

    /// Replace only the value of a data descriptor, keeping its
    /// attributes. Returns false for accessor descriptors.
    pub(crate) fn set_data_value(&mut self, value: JsValue) -> bool {
        match &mut self.kind {
            PropDescKind::Data { value: slot, .. } => {
                *slot = value;
                true
            }
            PropDescKind::Accessor { .. } => false,
        }
    }

    /// Make this descriptor non-writable and non-configurable,
    /// keeping enumerability (the `Object.freeze`/`seal` step).
    pub(crate) fn freeze_attrs(&mut self) {
        match &mut self.kind {
            PropDescKind::Data {
                writable,
                configurable,
                ..
            } => {
                *writable = false;
                *configurable = false;
            }
            PropDescKind::Accessor { configurable, .. } => {
                *configurable = false;
            }
        }
    }

    /// Make this descriptor non-configurable, keeping writability
    /// (the `Object.seal` step).
    pub(crate) fn seal_attrs(&mut self) {
        match &mut self.kind {
            PropDescKind::Data { configurable, .. } => *configurable = false,
            PropDescKind::Accessor { configurable, .. } => *configurable = false,
        }
    }
}

/// A user function payload. The defining environment is shared by
/// reference, so closures observe later mutations of captured
/// bindings (capture-by-reference, not the former capture-by-copy
/// deviation) and recursive references resolve through the same
/// record.
#[derive(Debug, Clone)]
pub(crate) struct UserFunction {
    pub name: Option<String>,
    pub params: Vec<Param>,
    pub body: UserBody,
    pub env: Environment,
    pub is_async: bool,
    pub is_arrow: bool,
    /// `this` captured at creation time (arrow functions only).
    pub captured_this: JsValue,
    /// Home object for `super` lookups (class and object methods).
    pub home_object: Option<JsValue>,
    /// Superclass constructor value (derived class constructors).
    pub super_class: Option<JsValue>,
    /// Whether `name` is a named function expression's own binding
    /// (visible only inside the function), as opposed to a
    /// declaration or method name.
    pub self_name: bool,
    /// Bytecode-compiled form of this function, when the M2-06
    /// compiler accepts the body. Set once at function-value
    /// creation; shared across calls (and clones) so per-site
    /// feedback/inline caches persist.
    pub compiled: Option<std::rc::Rc<crate::vm::bytecode::CompiledFunction>>,
}

/// The executable body of a user function.
#[derive(Debug, Clone)]
pub(crate) enum UserBody {
    Block(Vec<Stmt>),
    Expr(Box<Expr>),
}

/// Class payload stored on the constructor function object.
#[derive(Debug, Clone)]
pub(crate) struct ClassData {
    pub name: String,
    pub constructor: Option<Box<UserFunction>>,
    pub super_class: Option<JsValue>,
    /// The `.prototype` object created for the class.
    pub prototype: JsValue,
    /// Instance fields with keys resolved at class definition time.
    pub fields: Vec<ResolvedField>,
    /// The class scope environment (holds the inner class name
    /// binding); field initialisers evaluate here.
    pub env: Environment,
}

/// A class field whose key was resolved when the class was defined.
#[derive(Debug, Clone)]
pub(crate) struct ResolvedField {
    pub key: PropKey,
    pub init: Option<Expr>,
}

/// What makes a function object callable.
#[derive(Debug, Clone)]
pub(crate) enum CallableData {
    User(UserFunction),
    /// Index into the owning interpreter's native registry.
    Native(usize),
    Bound {
        target: JsValue,
        this_arg: JsValue,
        args: Vec<JsValue>,
    },
    Class(ClassData),
}

/// Proxy internal slots.
#[derive(Debug, Clone)]
pub(crate) struct ProxySlot {
    pub target: JsValue,
    pub handler: JsValue,
}

/// Fulfilment state of a Promise object.
#[derive(Debug, Clone)]
pub(crate) enum PromiseStatus {
    Pending,
    Fulfilled,
    Rejected,
}

/// State stored on a Promise object.
#[derive(Debug, Clone)]
pub(crate) struct PromiseState {
    pub status: PromiseStatus,
    pub value: Option<JsValue>,
    pub reactions: Vec<PromiseReaction>,
}

impl PromiseState {
    pub(crate) fn pending() -> Self {
        Self {
            status: PromiseStatus::Pending,
            value: None,
            reactions: Vec::new(),
        }
    }
}

/// One registered Promise reaction.
#[derive(Debug, Clone)]
pub(crate) enum PromiseReaction {
    Standard {
        on_fulfilled: Option<JsValue>,
        on_rejected: Option<JsValue>,
        resolve: JsValue,
        reject: JsValue,
    },
    /// Continuation of an async function suspended at an `await`.
    AsyncResume(Rc<RefCell<AsyncState>>),
}

struct JsObjectInner {
    /// Internal `[[Class]]` name (e.g. `"Array"`, `"Date"`,
    /// `"RegExp"`). Shared by every handle to this object, so
    /// a class tag assigned through one handle (for example
    /// `ArrayCreate` on a subclass instance) is visible
    /// through all of them.
    class: &'static str,
    properties: Vec<(PropKey, PropDesc)>,
    prototype: Option<JsValue>,
    callable: Option<CallableData>,
    proxy: Option<ProxySlot>,
    promise: Option<PromiseState>,
    primitive: Option<JsValue>,
    node_id: Option<spiral_dom::NodeId>,
    extensible: bool,
    /// `[[ErrorData]]` slot presence: set only on objects a
    /// native Error constructor created, never on the error
    /// prototype objects (their builtin tag is `"Object"`).
    error_data: bool,
}

/// A JavaScript object: an `Rc` handle to shared property storage.
#[derive(Clone)]
pub struct JsObject {
    inner: Rc<RefCell<JsObjectInner>>,
}

impl JsObject {
    /// Create a bare object with the given class tag. The prototype
    /// is null until the interpreter links one (plain objects get
    /// `Object.prototype` at creation in script code).
    pub fn new(class: &'static str) -> Self {
        Self {
            inner: Rc::new(RefCell::new(JsObjectInner {
                class,
                properties: Vec::new(),
                prototype: None,
                callable: None,
                proxy: None,
                promise: None,
                primitive: None,
                node_id: None,
                extensible: true,
                error_data: false,
            })),
        }
    }

    /// Create a null-prototype object (used by `Object.create(null)`).
    pub fn null_prototype(class: &'static str) -> Self {
        Self::new(class)
    }

    /// Create an object with the given prototype value.
    pub(crate) fn with_prototype(class: &'static str, prototype: Option<JsValue>) -> Self {
        let obj = Self::new(class);
        obj.set_prototype_value(prototype);
        obj
    }

    /// True when both handles share the same underlying object.
    pub fn same_object(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.inner, &other.inner)
    }

    /// The internal `[[Class]]` name shared by all handles to
    /// this object.
    pub(crate) fn class(&self) -> &'static str {
        self.inner.borrow().class
    }

    /// Set the internal `[[Class]]` name on the shared record,
    /// visible through every handle.
    pub(crate) fn set_class(&self, class: &'static str) {
        self.inner.borrow_mut().class = class;
    }

    /// Stable identity of the shared record, for clone memoisation
    /// and inline-cache holder checks.
    pub(crate) fn identity_id(&self) -> usize {
        Rc::as_ptr(&self.inner) as usize
    }

    fn find(&self, key: &str) -> Option<usize> {
        self.find_key(&PropKey::Str(key.to_string()))
    }

    fn find_key(&self, key: &PropKey) -> Option<usize> {
        let inner = self.inner.borrow();
        inner.properties.iter().position(|(k, _)| k == key)
    }

    /// `[[ErrorData]]` slot presence (error instances only).
    pub(crate) fn has_error_data(&self) -> bool {
        self.inner.borrow().error_data
    }

    /// Mark this object as carrying `[[ErrorData]]`.
    pub(crate) fn set_error_data(&self) {
        self.inner.borrow_mut().error_data = true;
    }

    /// The prototype value, if one is linked.
    pub(crate) fn prototype_value(&self) -> Option<JsValue> {
        self.inner.borrow().prototype.clone()
    }

    /// Link (or clear) the prototype.
    pub(crate) fn set_prototype_value(&self, prototype: Option<JsValue>) {
        self.inner.borrow_mut().prototype = prototype;
    }

    /// Internal `[[NodeId]]` slot for live DOM wrappers (invisible to JS).
    pub(crate) fn node_id(&self) -> Option<spiral_dom::NodeId> {
        self.inner.borrow().node_id
    }

    /// Set the internal `[[NodeId]]` slot on a live DOM wrapper.
    pub(crate) fn set_node_id(&self, id: Option<spiral_dom::NodeId>) {
        self.inner.borrow_mut().node_id = id;
    }

    /// Get a data property by key, walking the prototype chain.
    /// Accessor descriptors are skipped (the interpreter performs
    /// getter invocation through its own property path); this raw
    /// accessor backs Rust-side builders and tests.
    pub fn get(&self, key: &str) -> Option<JsValue> {
        let (own, prototype) = {
            let inner = self.inner.borrow();
            match inner
                .properties
                .iter()
                .find(|(k, _)| k.as_str() == Some(key))
            {
                Some((_, desc)) => (desc.data_value(), inner.prototype.clone()),
                None => (None, inner.prototype.clone()),
            }
        };
        if own.is_some() {
            return own;
        }
        match prototype {
            Some(JsValue::Object(obj)) | Some(JsValue::Function(obj)) => obj.get(key),
            _ => None,
        }
    }

    /// The own data value for `key`, if present as a data property.
    pub(crate) fn get_own(&self, key: &str) -> Option<JsValue> {
        self.own_descriptor(key).and_then(|d| d.data_value())
    }

    /// Set (or create) a data property, preserving the attributes
    /// of an existing data descriptor. This is the Rust-side
    /// construction path; script assignment goes through the
    /// interpreter, which honours writability and setters.
    pub fn set(&self, key: impl Into<String>, value: JsValue) {
        let key = PropKey::Str(key.into());
        let mut inner = self.inner.borrow_mut();
        match inner.properties.iter().position(|(k, _)| *k == key) {
            Some(index) => {
                if !inner.properties[index].1.set_data_value(value.clone()) {
                    inner.properties[index].1 = PropDesc::data(value);
                }
            }
            None => inner.properties.push((key, PropDesc::data(value))),
        }
    }

    /// Check if the object (not its prototype chain) has the property.
    pub fn has_own(&self, key: &str) -> bool {
        self.find(key).is_some()
    }

    /// Check if the object (not its prototype chain) has `key`.
    pub(crate) fn has_own_key(&self, key: &PropKey) -> bool {
        self.find_key(key).is_some()
    }

    /// Check if the object or its prototype chain has the property.
    pub fn has(&self, key: &str) -> bool {
        if self.has_own(key) {
            return true;
        }
        match self.prototype_value() {
            Some(JsValue::Object(obj)) | Some(JsValue::Function(obj)) => obj.has(key),
            _ => false,
        }
    }

    /// Delete an own property unconditionally (Rust-side path for
    /// array `pop` and builders). Script `delete` honours
    /// configurability in the interpreter.
    pub fn delete(&self, key: &str) -> bool {
        self.delete_key(&PropKey::Str(key.to_string()))
    }

    /// Delete an own property by key, unconditionally.
    pub(crate) fn delete_key(&self, key: &PropKey) -> bool {
        let mut inner = self.inner.borrow_mut();
        match inner.properties.iter().position(|(k, _)| k == key) {
            Some(index) => {
                inner.properties.remove(index);
                true
            }
            None => false,
        }
    }

    /// All own string property names in ECMAScript own-key order:
    /// integer indices ascending, then remaining string keys in
    /// creation order. Symbol keys are excluded (this is the
    /// `Object.keys`/`getOwnPropertyNames` view).
    pub fn own_keys(&self) -> Vec<String> {
        self.own_keys_all()
            .into_iter()
            .filter_map(|key| match key {
                PropKey::Str(s) => Some(s),
                PropKey::Sym(_) => None,
            })
            .collect()
    }

    /// All own property keys in ECMAScript own-key order: integer
    /// indices ascending, then string keys in creation order,
    /// then symbol keys in creation order.
    pub(crate) fn own_keys_all(&self) -> Vec<PropKey> {
        let inner = self.inner.borrow();
        let mut indexed: Vec<(u32, PropKey)> = Vec::new();
        let mut named: Vec<PropKey> = Vec::new();
        let mut symbols: Vec<PropKey> = Vec::new();
        for (key, _) in &inner.properties {
            match key {
                PropKey::Str(s) => match integer_index(s) {
                    Some(index) => indexed.push((index, key.clone())),
                    None => named.push(key.clone()),
                },
                PropKey::Sym(_) => symbols.push(key.clone()),
            }
        }
        indexed.sort_by_key(|(index, _)| *index);
        indexed
            .into_iter()
            .map(|(_, key)| key)
            .chain(named)
            .chain(symbols)
            .collect()
    }

    /// Own enumerable string property names in own-key order.
    pub(crate) fn own_enumerable_keys(&self) -> Vec<String> {
        self.own_enumerable_keys_all()
            .into_iter()
            .filter_map(|key| match key {
                PropKey::Str(s) => Some(s),
                PropKey::Sym(_) => None,
            })
            .collect()
    }

    /// Own enumerable property keys (string and symbol) in
    /// own-key order.
    pub(crate) fn own_enumerable_keys_all(&self) -> Vec<PropKey> {
        let inner = self.inner.borrow();
        let mut indexed: Vec<(u32, PropKey)> = Vec::new();
        let mut named: Vec<PropKey> = Vec::new();
        let mut symbols: Vec<PropKey> = Vec::new();
        for (key, desc) in &inner.properties {
            if !desc.is_enumerable() {
                continue;
            }
            match key {
                PropKey::Str(s) => match integer_index(s) {
                    Some(index) => indexed.push((index, key.clone())),
                    None => named.push(key.clone()),
                },
                PropKey::Sym(_) => symbols.push(key.clone()),
            }
        }
        indexed.sort_by_key(|(index, _)| *index);
        indexed
            .into_iter()
            .map(|(_, key)| key)
            .chain(named)
            .chain(symbols)
            .collect()
    }

    /// Snapshot of own string-keyed descriptors in creation
    /// order (the Rust-side builder/test view; symbol-keyed
    /// descriptors are in [`Self::all_descriptors`]).
    pub(crate) fn descriptors(&self) -> Vec<(String, PropDesc)> {
        self.inner
            .borrow()
            .properties
            .iter()
            .filter_map(|(key, desc)| match key {
                PropKey::Str(s) => Some((s.clone(), desc.clone())),
                PropKey::Sym(_) => None,
            })
            .collect()
    }

    /// Snapshot of all own descriptors in creation order.
    pub(crate) fn all_descriptors(&self) -> Vec<(PropKey, PropDesc)> {
        self.inner.borrow().properties.clone()
    }

    /// The own descriptor for `key`, if any.
    pub(crate) fn own_descriptor(&self, key: &str) -> Option<PropDesc> {
        self.own_descriptor_key(&PropKey::Str(key.to_string()))
    }

    /// The own descriptor for a string-or-symbol key, if any.
    pub(crate) fn own_descriptor_key(&self, key: &PropKey) -> Option<PropDesc> {
        let inner = self.inner.borrow();
        inner
            .properties
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, desc)| desc.clone())
    }

    /// Define or replace an own descriptor (Rust-side path and the
    /// interpreter's `Reflect.defineProperty`).
    pub(crate) fn define_descriptor(&self, key: &str, desc: PropDesc) {
        self.define_descriptor_key(&PropKey::Str(key.to_string()), desc);
    }

    /// Define or replace an own descriptor under a
    /// string-or-symbol key.
    pub(crate) fn define_descriptor_key(&self, key: &PropKey, desc: PropDesc) {
        let mut inner = self.inner.borrow_mut();
        match inner.properties.iter_mut().find(|(k, _)| k == key) {
            Some(slot) => slot.1 = desc,
            None => inner.properties.push((key.clone(), desc)),
        }
    }

    pub(crate) fn is_extensible(&self) -> bool {
        self.inner.borrow().extensible
    }

    pub(crate) fn set_extensible(&self, extensible: bool) {
        self.inner.borrow_mut().extensible = extensible;
    }

    pub(crate) fn callable(&self) -> Option<CallableData> {
        self.inner.borrow().callable.clone()
    }

    pub(crate) fn set_callable(&self, callable: CallableData) {
        self.inner.borrow_mut().callable = Some(callable);
    }

    pub(crate) fn proxy(&self) -> Option<ProxySlot> {
        self.inner.borrow().proxy.clone()
    }

    pub(crate) fn set_proxy(&self, slot: ProxySlot) {
        self.inner.borrow_mut().proxy = Some(slot);
    }

    /// Boxed primitive payload for wrapper objects (`new String(..)`).
    pub(crate) fn primitive_value(&self) -> Option<JsValue> {
        self.inner.borrow().primitive.clone()
    }

    pub(crate) fn set_primitive_value(&self, value: JsValue) {
        self.inner.borrow_mut().primitive = Some(value);
    }

    /// Run `f` against the Promise state, if this is a Promise.
    pub(crate) fn with_promise<R>(&self, f: impl FnOnce(&mut PromiseState) -> R) -> Option<R> {
        let mut inner = self.inner.borrow_mut();
        inner.promise.as_mut().map(f)
    }

    pub(crate) fn set_promise_state(&self, state: PromiseState) {
        self.inner.borrow_mut().promise = Some(state);
    }

    pub(crate) fn has_promise_state(&self) -> bool {
        self.inner.borrow().promise.is_some()
    }
}

/// The ECMAScript integer-index test: a canonical array index
/// string (`"0"` … `"4294967294"`, no leading zeros).
fn integer_index(key: &str) -> Option<u32> {
    if key.is_empty() || key.len() > 10 {
        return None;
    }
    let value: u32 = key.parse().ok()?;
    if value.to_string() == key && value < u32::MAX {
        Some(value)
    } else {
        None
    }
}

impl PartialEq for JsObject {
    fn eq(&self, other: &Self) -> bool {
        self.same_object(other)
    }
}

impl fmt::Debug for JsObject {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let keys: Vec<String> = {
            let inner = self.inner.borrow();
            inner.properties.iter().map(|(k, _)| k.label()).collect()
        };
        write!(f, "JsObject(class={:?}, keys={keys:?})", self.class())
    }
}

impl Default for JsObject {
    fn default() -> Self {
        Self::new("Object")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_basic_properties() {
        let obj = JsObject::new("Object");
        obj.set("x", JsValue::Number(42.0));
        assert_eq!(obj.get("x"), Some(JsValue::Number(42.0)));
        assert!(obj.has_own("x"));
        assert!(!obj.has_own("y"));
    }

    #[test]
    fn test_shared_alias_mutation() {
        let obj = JsObject::new("Object");
        let alias = obj.clone();
        alias.set("count", JsValue::Number(1.0));
        assert_eq!(obj.get("count"), Some(JsValue::Number(1.0)));
        assert!(obj.same_object(&alias));
        assert_eq!(obj, alias);
    }

    #[test]
    fn test_class_shared_across_handles() {
        // The class tag lives in the shared record, so setting
        // it through one handle (ArrayCreate on a subclass
        // instance) is visible through every other handle.
        let obj = JsObject::new("Object");
        let alias = obj.clone();
        alias.set_class("Array");
        assert_eq!(obj.class(), "Array");
    }

    #[test]
    fn test_delete() {
        let obj = JsObject::new("Object");
        obj.set("x", JsValue::Number(1.0));
        assert!(obj.delete("x"));
        assert!(!obj.has_own("x"));
        assert!(!obj.delete("x")); // already gone
    }

    #[test]
    fn test_own_keys_order() {
        let obj = JsObject::new("Object");
        obj.set("b", JsValue::Null);
        obj.set("2", JsValue::Null);
        obj.set("a", JsValue::Null);
        obj.set("10", JsValue::Null);
        obj.set("1", JsValue::Null);
        assert_eq!(
            obj.own_keys(),
            vec![
                "1".to_string(),
                "2".to_string(),
                "10".to_string(),
                "b".to_string(),
                "a".to_string()
            ]
        );
    }

    #[test]
    fn test_prototype_walk_and_descriptors() {
        let proto = JsObject::new("Object");
        proto.set("inherited", JsValue::Number(7.0));
        let obj = JsObject::with_prototype("Object", Some(JsValue::Object(proto.clone())));
        assert_eq!(obj.get("inherited"), Some(JsValue::Number(7.0)));
        assert!(!obj.has_own("inherited"));
        assert!(obj.has("inherited"));
        obj.define_descriptor(
            "hidden",
            PropDesc::data_attrs(JsValue::Bool(true), false, false, false),
        );
        assert_eq!(obj.own_enumerable_keys(), Vec::<String>::new());
        assert!(obj.own_descriptor("hidden").is_some());
    }
}
