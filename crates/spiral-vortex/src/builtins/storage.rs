//! Page storage JavaScript bindings (M3-10): `localStorage`,
//! `sessionStorage`, `indexedDB`, and `navigator.storage` / OPFS.
//!
//! The engine stays independent of the storage crate: natives
//! call a [`StorageBackend`] trait the host implements (the
//! renderer adapts its browser-mediated storage channel). Values,
//! keys and requests are converted here; partition identity and
//! policy stay in the browser process.
//!
//! Subset boundaries are documented rather than hidden:
//!
//! - IndexedDB record values are JSON-representable values (no
//!   Blob/File/Date/Map structured clone), encoded as UTF-8 JSON
//!   bytes so inline `keyPath` and index extraction can read them.
//! - IndexedDB transactions auto-commit at the next microtask
//!   boundary: requests are collected synchronously and executed
//!   through one atomic backend transaction. Requests and
//!   transactions expose `on*` event-handler properties (plus
//!   `result`, `error`, `readyState`); `addEventListener` is not
//!   implemented.
//! - OPFS exposes directory/file handles, `getFile()`, and
//!   `createWritable()` (streaming trait objects are not modelled);
//!   `navigator.storage` exposes `getDirectory`, `estimate`,
//!   `persist`, and `persisted`, all Promise-shaped.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use crate::builtins::json;
use crate::builtins::promise::{create_promise, reject_promise, resolve_promise};
use crate::value::object::{JsObject, PropDesc, ProxySlot};
use crate::value::JsValue;
use crate::vm::interpreter::{first_arg, FlowError, FlowResult, Interpreter, Job};

/// A DOM-exception-shaped failure crossing the storage host
/// boundary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StorageFailure {
    /// DOM exception name (`QuotaExceededError`, `DataError`, …).
    pub name: String,
    /// Human-readable detail.
    pub message: String,
}

impl StorageFailure {
    /// Build a failure with an explicit DOM exception name.
    #[must_use]
    pub fn new(name: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            message: message.into(),
        }
    }
}

/// Web Storage area selector.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StorageArea {
    /// Local Storage.
    Local,
    /// Session Storage.
    Session,
}

/// Object store creation options as the binding needs them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoreOptions {
    /// Auto-increment numeric keys.
    pub auto_increment: bool,
    /// Optional inline dot-separated key path.
    pub key_path: Option<String>,
}

/// Secondary index creation options.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexOptions {
    /// Dot-separated key path.
    pub key_path: String,
    /// Unique index.
    pub unique: bool,
    /// Split array-valued keys into per-element entries.
    pub multi_entry: bool,
}

/// An IndexedDB key on the binding side.
#[derive(Debug, Clone, PartialEq)]
pub enum KeyValue {
    /// Finite number.
    Number(f64),
    /// String.
    Text(String),
    /// Array of keys.
    Array(Vec<KeyValue>),
}

/// An IndexedDB key range on the binding side.
#[derive(Debug, Clone, PartialEq)]
pub struct KeyRange {
    /// Lower bound.
    pub lower: Option<KeyValue>,
    /// Upper bound.
    pub upper: Option<KeyValue>,
    /// Exclude the lower bound itself.
    pub lower_open: bool,
    /// Exclude the upper bound itself.
    pub upper_open: bool,
}

/// Cursor direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CursorDirection {
    /// Forward.
    Next,
    /// Forward, unique keys.
    NextUnique,
    /// Backward.
    Prev,
    /// Backward, unique keys.
    PrevUnique,
}

/// One request queued inside a transaction.
#[derive(Debug, Clone, PartialEq)]
pub enum TxOp {
    /// Insert or replace a record.
    Put {
        /// Store name.
        store: String,
        /// Explicit key (absent for inline/auto-increment).
        key: Option<KeyValue>,
        /// JSON-encoded record value.
        value: Vec<u8>,
    },
    /// Insert a new record (constraint on existing key).
    Add {
        /// Store name.
        store: String,
        /// Explicit key.
        key: Option<KeyValue>,
        /// JSON-encoded record value.
        value: Vec<u8>,
    },
    /// Read a record.
    Get {
        /// Store name.
        store: String,
        /// Primary key.
        key: KeyValue,
    },
    /// Read records.
    GetAll {
        /// Store name.
        store: String,
        /// Optional range.
        range: Option<KeyRange>,
    },
    /// Read primary keys.
    GetAllKeys {
        /// Store name.
        store: String,
        /// Optional range.
        range: Option<KeyRange>,
    },
    /// Count records.
    Count {
        /// Store name.
        store: String,
        /// Optional range.
        range: Option<KeyRange>,
    },
    /// Delete a record.
    Delete {
        /// Store name.
        store: String,
        /// Primary key.
        key: KeyValue,
    },
    /// Clear a store.
    Clear {
        /// Store name.
        store: String,
    },
    /// Open a cursor snapshot.
    OpenCursor {
        /// Store name.
        store: String,
        /// Optional index name.
        index: Option<String>,
        /// Optional range.
        range: Option<KeyRange>,
        /// Direction.
        direction: CursorDirection,
        /// Omit values (key cursor).
        key_only: bool,
    },
    /// Read through an index.
    IndexGet {
        /// Store name.
        store: String,
        /// Index name.
        index: String,
        /// Index key.
        key: KeyValue,
    },
    /// Read all index entries.
    IndexGetAll {
        /// Store name.
        store: String,
        /// Index name.
        index: String,
        /// Optional range.
        range: Option<KeyRange>,
    },
    /// Read all primary keys through an index.
    IndexGetAllKeys {
        /// Store name.
        store: String,
        /// Index name.
        index: String,
        /// Optional range.
        range: Option<KeyRange>,
    },
    /// Count index entries.
    IndexCount {
        /// Store name.
        store: String,
        /// Index name.
        index: String,
        /// Optional range.
        range: Option<KeyRange>,
    },
}

/// The result of one [`TxOp`].
#[derive(Debug, Clone, PartialEq)]
pub enum TxResult {
    /// Stored key.
    Key(KeyValue),
    /// Record bytes.
    Value(Option<Vec<u8>>),
    /// Records.
    Entries(Vec<(KeyValue, Vec<u8>)>),
    /// Keys.
    Keys(Vec<KeyValue>),
    /// Count.
    Count(usize),
    /// Cursor entries.
    Cursor(Vec<CursorEntry>),
    /// Index query records.
    IndexRecords(Vec<IndexRecord>),
    /// No value.
    Done,
}

/// One cursor entry.
#[derive(Debug, Clone, PartialEq)]
pub struct CursorEntry {
    /// Cursor key.
    pub key: KeyValue,
    /// Primary key.
    pub primary_key: KeyValue,
    /// Value bytes (absent for key cursors).
    pub value: Option<Vec<u8>>,
}

/// One index query record.
#[derive(Debug, Clone, PartialEq)]
pub struct IndexRecord {
    /// Index key.
    pub key: KeyValue,
    /// Primary key.
    pub primary_key: KeyValue,
    /// Record bytes.
    pub value: Vec<u8>,
}

/// Open result for a database.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OpenInfo {
    /// Version before the open (`None` when newly created).
    pub old_version: Option<u64>,
    /// Version after the open.
    pub version: u64,
}

/// OPFS entry kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpfsKind {
    /// Directory.
    Directory,
    /// File.
    File,
}

/// OPFS entry metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpfsEntryInfo {
    /// Base name.
    pub name: String,
    /// Kind.
    pub kind: OpfsKind,
    /// Byte size.
    pub size: u64,
}

/// A cursor position.
#[derive(Debug, Clone, PartialEq)]
pub struct CursorInfo {
    /// Handle id (`0` when exhausted).
    pub id: u64,
    /// Current key.
    pub key: Option<KeyValue>,
    /// Current primary key.
    pub primary_key: Option<KeyValue>,
    /// Current value bytes.
    pub value: Option<Vec<u8>>,
}

/// Synchronous host operations backing the storage bindings. The
/// renderer implements this over its browser-mediated storage
/// channel; tests implement it in memory.
pub trait StorageBackend {
    /// Read a Web Storage item.
    fn web_get(&self, area: StorageArea, key: &str) -> Result<Option<String>, StorageFailure>;
    /// Set a Web Storage item.
    fn web_set(&self, area: StorageArea, key: &str, value: &str) -> Result<(), StorageFailure>;
    /// Remove a Web Storage item.
    fn web_remove(&self, area: StorageArea, key: &str) -> Result<(), StorageFailure>;
    /// Clear a Web Storage area.
    fn web_clear(&self, area: StorageArea) -> Result<(), StorageFailure>;
    /// Keys in insertion order.
    fn web_keys(&self, area: StorageArea) -> Result<Vec<String>, StorageFailure>;
    /// Open a database.
    fn idb_open(&self, name: &str, version: Option<u64>) -> Result<OpenInfo, StorageFailure>;
    /// Delete a database.
    fn idb_delete_database(&self, name: &str) -> Result<(), StorageFailure>;
    /// List database names.
    fn idb_list_databases(&self) -> Result<Vec<String>, StorageFailure>;
    /// Create an object store.
    fn idb_create_store(
        &self,
        database: &str,
        store: &str,
        options: StoreOptions,
    ) -> Result<(), StorageFailure>;
    /// Delete an object store.
    fn idb_delete_store(&self, database: &str, store: &str) -> Result<(), StorageFailure>;
    /// List object stores.
    fn idb_list_stores(&self, database: &str) -> Result<Vec<String>, StorageFailure>;
    /// Create an index.
    fn idb_create_index(
        &self,
        database: &str,
        store: &str,
        index: &str,
        options: IndexOptions,
    ) -> Result<(), StorageFailure>;
    /// Delete an index.
    fn idb_delete_index(
        &self,
        database: &str,
        store: &str,
        index: &str,
    ) -> Result<(), StorageFailure>;
    /// List indexes.
    fn idb_list_indexes(&self, database: &str, store: &str) -> Result<Vec<String>, StorageFailure>;
    /// Apply an atomic transaction.
    fn idb_transaction(
        &self,
        database: &str,
        ops: Vec<TxOp>,
    ) -> Result<Vec<TxResult>, StorageFailure>;
    /// Open a cursor handle.
    #[allow(clippy::too_many_arguments)]
    fn idb_open_cursor(
        &self,
        database: &str,
        store: &str,
        index: Option<&str>,
        range: Option<&KeyRange>,
        direction: CursorDirection,
        key_only: bool,
    ) -> Result<CursorInfo, StorageFailure>;
    /// Advance a cursor handle.
    fn idb_cursor_continue(&self, cursor_id: u64, count: u32)
        -> Result<CursorInfo, StorageFailure>;
    /// Delete a record directly (cursor.delete).
    fn idb_delete_record(
        &self,
        database: &str,
        store: &str,
        key: KeyValue,
    ) -> Result<(), StorageFailure>;
    /// Close a cursor handle.
    fn idb_cursor_close(&self, cursor_id: u64) -> Result<bool, StorageFailure>;
    /// Create one OPFS directory level.
    fn opfs_create_dir(&self, path: &str) -> Result<(), StorageFailure>;
    /// Create an OPFS directory tree.
    fn opfs_create_dir_all(&self, path: &str) -> Result<(), StorageFailure>;
    /// Write an OPFS file.
    fn opfs_write_file(&self, path: &str, contents: Vec<u8>) -> Result<(), StorageFailure>;
    /// Read an OPFS file.
    fn opfs_read_file(&self, path: &str) -> Result<Vec<u8>, StorageFailure>;
    /// Remove an OPFS file.
    fn opfs_remove_file(&self, path: &str) -> Result<(), StorageFailure>;
    /// Remove an OPFS directory tree.
    fn opfs_remove_dir(&self, path: &str) -> Result<(), StorageFailure>;
    /// List an OPFS directory.
    fn opfs_list_dir(&self, path: &str) -> Result<Vec<OpfsEntryInfo>, StorageFailure>;
    /// Stat an OPFS entry.
    fn opfs_stat(&self, path: &str) -> Result<OpfsEntryInfo, StorageFailure>;
    /// Usage estimate `(usage, quota)`.
    fn estimate(&self) -> Result<(u64, u64), StorageFailure>;
    /// Request persistent durability.
    fn persist(&self) -> Result<bool, StorageFailure>;
    /// Query persistent durability.
    fn persisted(&self) -> Result<bool, StorageFailure>;
}

fn dom_error_value(interp: &Interpreter, name: &str, message: &str) -> JsValue {
    let error = interp.make_error("Error", message.to_string());
    if let Some(obj) = error.as_object() {
        obj.set("name", JsValue::String(name.to_string()));
    }
    error
}

fn throw_failure(interp: &Interpreter, failure: StorageFailure) -> FlowError {
    FlowError::Throw(dom_error_value(interp, &failure.name, &failure.message))
}

fn dom_error(interp: &Interpreter, name: &str, message: impl AsRef<str>) -> FlowError {
    FlowError::Throw(dom_error_value(interp, name, message.as_ref()))
}

fn resolved_promise(interp: &mut Interpreter, value: JsValue) -> JsValue {
    let promise = create_promise(interp);
    resolve_promise(interp, &promise, value);
    promise
}

fn rejected_promise(interp: &mut Interpreter, name: &str, message: &str) -> JsValue {
    let promise = create_promise(interp);
    let reason = dom_error_value(interp, name, message);
    reject_promise(interp, &promise, &reason);
    promise
}

fn fight_promise_failure(interp: &mut Interpreter, failure: StorageFailure) -> JsValue {
    rejected_promise(interp, &failure.name, &failure.message)
}

fn arg_string(interp: &mut Interpreter, args: &[JsValue], index: usize) -> FlowResult<String> {
    let value = args.get(index).cloned().unwrap_or(JsValue::Undefined);
    interp.to_js_string(&value)
}

fn truthy_option(interp: &mut Interpreter, object: &JsValue, key: &str) -> FlowResult<bool> {
    if !matches!(object, JsValue::Object(_) | JsValue::Function(_)) {
        return Ok(false);
    }
    let value = interp.get_property(object, key)?;
    Ok(!matches!(
        value,
        JsValue::Undefined | JsValue::Null | JsValue::Bool(false)
    ) && match &value {
        JsValue::Number(n) => *n != 0.0 && !n.is_nan(),
        JsValue::String(s) => !s.is_empty(),
        _ => true,
    })
}

fn key_to_value(interp: &mut Interpreter, key: &KeyValue) -> JsValue {
    match key {
        KeyValue::Number(number) => JsValue::Number(*number),
        KeyValue::Text(text) => JsValue::String(text.clone()),
        KeyValue::Array(items) => {
            let mut values = Vec::with_capacity(items.len());
            for item in items {
                values.push(key_to_value(interp, item));
            }
            interp.create_array(values)
        }
    }
}

fn value_to_key(interp: &mut Interpreter, value: &JsValue) -> FlowResult<KeyValue> {
    match value {
        JsValue::Number(number) if number.is_finite() => Ok(KeyValue::Number(*number)),
        JsValue::String(text) => Ok(KeyValue::Text(text.clone())),
        JsValue::Object(_) | JsValue::Function(_) if interp.is_array_value(value) => {
            let items = interp.array_like_values(value)?;
            let mut keys = Vec::with_capacity(items.len());
            for item in items {
                keys.push(value_to_key(interp, &item)?);
            }
            Ok(KeyValue::Array(keys))
        }
        _ => Err(dom_error(
            interp,
            "DataError",
            "value is not a valid IndexedDB key",
        )),
    }
}

fn parse_range(interp: &mut Interpreter, value: Option<&JsValue>) -> FlowResult<Option<KeyRange>> {
    let Some(value) = value else {
        return Ok(None);
    };
    if matches!(value, JsValue::Undefined | JsValue::Null) {
        return Ok(None);
    }
    let is_range = value
        .as_object()
        .is_some_and(|obj| obj.class() == "IDBKeyRange");
    if !is_range {
        let only = value_to_key(interp, value)?;
        return Ok(Some(KeyRange {
            lower: Some(only.clone()),
            upper: Some(only),
            lower_open: false,
            upper_open: false,
        }));
    }
    let read_bound = |interp: &mut Interpreter, name: &str| -> FlowResult<Option<KeyValue>> {
        let bound = interp.get_property(value, name)?;
        match bound {
            JsValue::Undefined | JsValue::Null => Ok(None),
            other => value_to_key(interp, &other).map(Some),
        }
    };
    let lower = read_bound(interp, "lower")?;
    let upper = read_bound(interp, "upper")?;
    let lower_open = truthy_option(interp, value, "lowerOpen")?;
    let upper_open = truthy_option(interp, value, "upperOpen")?;
    Ok(Some(KeyRange {
        lower,
        upper,
        lower_open,
        upper_open,
    }))
}

fn parse_direction(
    interp: &mut Interpreter,
    value: Option<&JsValue>,
) -> FlowResult<CursorDirection> {
    let Some(value) = value else {
        return Ok(CursorDirection::Next);
    };
    if matches!(value, JsValue::Undefined | JsValue::Null) {
        return Ok(CursorDirection::Next);
    }
    let text = interp.to_js_string(value)?;
    match text.as_str() {
        "next" => Ok(CursorDirection::Next),
        "nextunique" => Ok(CursorDirection::NextUnique),
        "prev" => Ok(CursorDirection::Prev),
        "prevunique" => Ok(CursorDirection::PrevUnique),
        other => Err(dom_error(
            interp,
            "TypeError",
            format!("invalid cursor direction \"{other}\""),
        )),
    }
}

fn encode_record_value(interp: &mut Interpreter, value: &JsValue) -> FlowResult<Vec<u8>> {
    if matches!(value, JsValue::Undefined) {
        return Err(dom_error(
            interp,
            "DataError",
            "IndexedDB value must not be undefined",
        ));
    }
    match json::stringify_to_text(interp, value) {
        Ok(Some(text)) => Ok(text.into_bytes()),
        Ok(None) => Err(dom_error(
            interp,
            "DataError",
            "IndexedDB value is not JSON-representable in this subset",
        )),
        Err(_) => Err(dom_error(
            interp,
            "DataError",
            "IndexedDB value is not JSON-representable in this subset",
        )),
    }
}

fn decode_record_value(interp: &mut Interpreter, bytes: &[u8]) -> FlowResult<JsValue> {
    let text = std::str::from_utf8(bytes).map_err(|_| {
        dom_error(
            interp,
            "DataError",
            "stored IndexedDB value is not UTF-8 JSON",
        )
    })?;
    json::parse_json_text(text)
}

// ---------------------------------------------------------------------
// Web Storage
// ---------------------------------------------------------------------

fn web_storage_object(
    interp: &mut Interpreter,
    backend: Rc<dyn StorageBackend>,
    area: StorageArea,
) -> JsValue {
    let target = JsObject::new("Storage");

    let get_backend = Rc::clone(&backend);
    let get_item = interp.make_native("getItem", 1, move |interp, _this, args, _new| {
        let key = arg_string(interp, &args, 0)?;
        match get_backend.web_get(area, &key) {
            Ok(Some(value)) => Ok(JsValue::String(value)),
            Ok(None) => Ok(JsValue::Null),
            Err(failure) => Err(throw_failure(interp, failure)),
        }
    });
    target.set("getItem", get_item);

    let set_backend = Rc::clone(&backend);
    let set_item = interp.make_native("setItem", 2, move |interp, _this, args, _new| {
        let key = arg_string(interp, &args, 0)?;
        let value = arg_string(interp, &args, 1)?;
        match set_backend.web_set(area, &key, &value) {
            Ok(()) => Ok(JsValue::Undefined),
            Err(failure) => Err(throw_failure(interp, failure)),
        }
    });
    target.set("setItem", set_item);

    let remove_backend = Rc::clone(&backend);
    let remove_item = interp.make_native("removeItem", 1, move |interp, _this, args, _new| {
        let key = arg_string(interp, &args, 0)?;
        match remove_backend.web_remove(area, &key) {
            Ok(()) => Ok(JsValue::Undefined),
            Err(failure) => Err(throw_failure(interp, failure)),
        }
    });
    target.set("removeItem", remove_item);

    let clear_backend = Rc::clone(&backend);
    let clear = interp.make_native(
        "clear",
        0,
        move |interp, _this, _args, _new| match clear_backend.web_clear(area) {
            Ok(()) => Ok(JsValue::Undefined),
            Err(failure) => Err(throw_failure(interp, failure)),
        },
    );
    target.set("clear", clear);

    let key_backend = Rc::clone(&backend);
    let key_at = interp.make_native("key", 1, move |interp, _this, args, _new| {
        let index = interp.to_number_value(&first_arg(&args))?;
        if !index.is_finite() || index < 0.0 {
            return Ok(JsValue::Null);
        }
        let index = index as usize;
        match key_backend.web_keys(area) {
            Ok(keys) => Ok(keys
                .get(index)
                .map_or(JsValue::Null, |key| JsValue::String(key.clone()))),
            Err(failure) => Err(throw_failure(interp, failure)),
        }
    });
    target.set("key", key_at);

    let length_backend = Rc::clone(&backend);
    let length_getter =
        interp.make_native(
            "get length",
            0,
            move |interp, _this, _args, _new| match length_backend.web_keys(area) {
                Ok(keys) => Ok(JsValue::Number(keys.len() as f64)),
                Err(failure) => Err(throw_failure(interp, failure)),
            },
        );
    target.define_descriptor(
        "length",
        PropDesc::accessor(Some(length_getter), None, false, true),
    );

    // Named property access through a Proxy: get/set/has/delete.
    let handler = JsObject::new("Object");
    let trap_target = target.clone();
    let get_trap_backend = Rc::clone(&backend);
    let get_trap = interp.make_native("get", 3, move |interp, _this, args, _new| {
        let key_value = args.get(1).cloned().unwrap_or(JsValue::Undefined);
        let key = interp.to_js_string(&key_value)?;
        if let Some(own) = trap_target.get_own(&key) {
            return Ok(own);
        }
        if key == "length" {
            return match get_trap_backend.web_keys(area) {
                Ok(keys) => Ok(JsValue::Number(keys.len() as f64)),
                Err(failure) => Err(throw_failure(interp, failure)),
            };
        }
        match get_trap_backend.web_get(area, &key) {
            Ok(Some(value)) => Ok(JsValue::String(value)),
            Ok(None) => Ok(JsValue::Undefined),
            Err(failure) => Err(throw_failure(interp, failure)),
        }
    });
    handler.set("get", get_trap);

    let set_trap_backend = Rc::clone(&backend);
    let trap_target_set = target.clone();
    let set_trap = interp.make_native("set", 4, move |interp, _this, args, _new| {
        let key_value = args.get(1).cloned().unwrap_or(JsValue::Undefined);
        let key = interp.to_js_string(&key_value)?;
        let value_value = args.get(2).cloned().unwrap_or(JsValue::Undefined);
        if trap_target_set.has_own(&key) || key == "length" {
            return Ok(JsValue::Bool(true));
        }
        let value = interp.to_js_string(&value_value)?;
        match set_trap_backend.web_set(area, &key, &value) {
            Ok(()) => Ok(JsValue::Bool(true)),
            Err(failure) => Err(throw_failure(interp, failure)),
        }
    });
    handler.set("set", set_trap);

    let has_trap_backend = Rc::clone(&backend);
    let trap_target_has = target.clone();
    let has_trap = interp.make_native("has", 2, move |interp, _this, args, _new| {
        let key_value = args.get(1).cloned().unwrap_or(JsValue::Undefined);
        let key = interp.to_js_string(&key_value)?;
        if trap_target_has.has_own(&key) || key == "length" {
            return Ok(JsValue::Bool(true));
        }
        match has_trap_backend.web_get(area, &key) {
            Ok(Some(_)) => Ok(JsValue::Bool(true)),
            Ok(None) => Ok(JsValue::Bool(false)),
            Err(failure) => Err(throw_failure(interp, failure)),
        }
    });
    handler.set("has", has_trap);

    let delete_trap_backend = Rc::clone(&backend);
    let delete_trap = interp.make_native("deleteProperty", 2, move |interp, _this, args, _new| {
        let key_value = args.get(1).cloned().unwrap_or(JsValue::Undefined);
        let key = interp.to_js_string(&key_value)?;
        match delete_trap_backend.web_remove(area, &key) {
            Ok(()) => Ok(JsValue::Bool(true)),
            Err(failure) => Err(throw_failure(interp, failure)),
        }
    });
    handler.set("deleteProperty", delete_trap);

    let proxy = JsObject::with_prototype("Storage", Some(interp.object_prototype_value()));
    proxy.set_proxy(ProxySlot {
        target: JsValue::Object(target),
        handler: JsValue::Object(handler),
    });
    JsValue::Object(proxy)
}

// ---------------------------------------------------------------------
// IndexedDB
// ---------------------------------------------------------------------

#[derive(Clone)]
struct StoreMeta {
    key_path: Option<String>,
    auto_increment: bool,
}

#[derive(Clone)]
struct DatabaseState {
    name: String,
    version: u64,
    stores: Rc<RefCell<HashMap<String, StoreMeta>>>,
}

#[derive(Clone)]
struct CursorMeta {
    store: String,
    key_only: bool,
}

struct TxRequest {
    request: JsObject,
    cursor: Option<CursorMeta>,
}

struct TxState {
    backend: Rc<dyn StorageBackend>,
    database: String,
    ops: Vec<TxOp>,
    requests: Vec<TxRequest>,
    tx: JsObject,
    scheduled: bool,
    committed: bool,
    aborted: bool,
}

type TxHandle = Rc<RefCell<TxState>>;

fn make_request(class: &'static str) -> JsObject {
    let request = JsObject::new(class);
    request.set("result", JsValue::Undefined);
    request.set("error", JsValue::Null);
    request.set("readyState", JsValue::String("pending".to_string()));
    request.set("onsuccess", JsValue::Null);
    request.set("onerror", JsValue::Null);
    request
}

fn make_event(target: &JsValue, event_type: &str) -> JsValue {
    let event = JsObject::new("Event");
    event.set("type", JsValue::String(event_type.to_string()));
    event.set("target", target.clone());
    event.set("currentTarget", target.clone());
    JsValue::Object(event)
}

fn fire_handler(
    interp: &mut Interpreter,
    target: &JsValue,
    property: &str,
    event_type: &str,
) -> FlowResult<()> {
    let handler = interp.get_property(target, property)?;
    if interp.is_callable(&handler) {
        let event = make_event(target, event_type);
        let result = interp.call_value(handler, target.clone(), vec![event])?;
        let _ = result;
    }
    Ok(())
}

struct CursorState {
    backend: Rc<dyn StorageBackend>,
    database: String,
    store: String,
    entries: Vec<CursorEntry>,
    position: usize,
    key_only: bool,
    request: Option<JsObject>,
    object: JsObject,
}

type CursorHandle = Rc<RefCell<CursorState>>;

fn set_cursor_properties(interp: &mut Interpreter, handle: &CursorHandle) -> FlowResult<()> {
    let (object, key, primary_key, value, exhausted) = {
        let state = handle.borrow();
        let object = state.object.clone();
        match state.entries.get(state.position) {
            Some(entry) => (
                object,
                entry.key.clone(),
                entry.primary_key.clone(),
                entry.value.clone(),
                false,
            ),
            None => (
                object,
                KeyValue::Text(String::new()),
                KeyValue::Text(String::new()),
                None,
                true,
            ),
        }
    };
    if exhausted {
        object.set("key", JsValue::Null);
        object.set("primaryKey", JsValue::Null);
        object.set("value", JsValue::Null);
        return Ok(());
    }
    let key_value = key_to_value(interp, &key);
    let primary_value = key_to_value(interp, &primary_key);
    let value_value = match value {
        Some(bytes) => decode_record_value(interp, &bytes)?,
        None => JsValue::Null,
    };
    let key_only = handle.borrow().key_only;
    object.set("key", key_value);
    object.set("primaryKey", primary_value);
    object.set(
        "value",
        if key_only {
            JsValue::Undefined
        } else {
            value_value
        },
    );
    Ok(())
}

fn advance_cursor(
    interp: &mut Interpreter,
    handle: &CursorHandle,
    step: usize,
) -> FlowResult<JsValue> {
    let (exhausted, request, object) = {
        let mut state = handle.borrow_mut();
        state.position = state.position.saturating_add(step);
        let exhausted = state.position >= state.entries.len();
        (exhausted, state.request.clone(), state.object.clone())
    };
    if exhausted {
        object.set("key", JsValue::Null);
        object.set("primaryKey", JsValue::Null);
        object.set("value", JsValue::Null);
    } else {
        set_cursor_properties(interp, handle)?;
    }
    let cursor_value = JsValue::Object(object);
    if let Some(request) = request {
        let request_value = JsValue::Object(request.clone());
        request.set("readyState", JsValue::String("done".to_string()));
        if exhausted {
            request.set("result", JsValue::Null);
        } else {
            request.set("result", cursor_value);
        }
        fire_handler(interp, &request_value, "onsuccess", "success")?;
    }
    Ok(JsValue::Undefined)
}

fn make_cursor_object(
    interp: &mut Interpreter,
    backend: Rc<dyn StorageBackend>,
    database: String,
    meta: &CursorMeta,
    entries: Vec<CursorEntry>,
    request: Option<JsObject>,
) -> FlowResult<JsValue> {
    let cursor_obj = JsObject::new("IDBCursorWithValue");
    let state = Rc::new(RefCell::new(CursorState {
        backend: Rc::clone(&backend),
        database: database.clone(),
        store: meta.store.clone(),
        entries,
        position: 0,
        key_only: meta.key_only,
        request,
        object: cursor_obj.clone(),
    }));
    set_cursor_properties(interp, &state)?;

    let continue_handle = Rc::clone(&state);
    let continue_fn = interp.make_native("continue", 0, move |interp, _this, args, _new| {
        let step = if let Some(key_value) = args.first() {
            if matches!(key_value, JsValue::Undefined | JsValue::Null) {
                1
            } else {
                // Skip entries whose key does not advance past the
                // supplied key (spec continue(key) positioning).
                let target = value_to_key(interp, key_value)?;
                let mut step = 1usize;
                while {
                    let state = continue_handle.borrow();
                    state
                        .entries
                        .get(state.position + step)
                        .is_some_and(|entry| !key_less(&target, &entry.key))
                } {
                    step += 1;
                }
                step
            }
        } else {
            1
        };
        let handle = Rc::clone(&continue_handle);
        let trigger = interp.make_native("cursorContinue", 0, move |interp, _this, _args, _new| {
            advance_cursor(interp, &handle, step)
        });
        interp.enqueue_job(Job::Call {
            func: trigger,
            this: JsValue::Undefined,
            args: Vec::new(),
        });
        Ok(JsValue::Undefined)
    });
    cursor_obj.set("continue", continue_fn);

    let advance_handle = Rc::clone(&state);
    let advance_fn = interp.make_native("advance", 1, move |interp, _this, args, _new| {
        let count = interp.to_number_value(&first_arg(&args))?;
        if !count.is_finite() || count < 1.0 {
            return Err(dom_error(
                interp,
                "TypeError",
                "cursor.advance count must be at least 1",
            ));
        }
        let step = count as usize;
        let handle = Rc::clone(&advance_handle);
        let trigger = interp.make_native("cursorAdvance", 0, move |interp, _this, _args, _new| {
            advance_cursor(interp, &handle, step)
        });
        interp.enqueue_job(Job::Call {
            func: trigger,
            this: JsValue::Undefined,
            args: Vec::new(),
        });
        Ok(JsValue::Undefined)
    });
    cursor_obj.set("advance", advance_fn);

    let delete_handle = Rc::clone(&state);
    let delete_fn = interp.make_native("delete", 0, move |interp, _this, _args, _new| {
        let (backend, database, store, key) = {
            let state = delete_handle.borrow();
            let entry = state
                .entries
                .get(state.position)
                .ok_or_else(|| dom_error(interp, "InvalidStateError", "cursor is exhausted"))?;
            (
                Rc::clone(&state.backend),
                state.database.clone(),
                state.store.clone(),
                entry.primary_key.clone(),
            )
        };
        match backend.idb_delete_record(&database, &store, key) {
            Ok(()) => Ok(JsValue::Undefined),
            Err(failure) => Err(throw_failure(interp, failure)),
        }
    });
    cursor_obj.set("delete", delete_fn);
    Ok(JsValue::Object(cursor_obj))
}

fn key_less(left: &KeyValue, right: &KeyValue) -> bool {
    key_compare(left, right) == std::cmp::Ordering::Less
}

fn key_rank(key: &KeyValue) -> u8 {
    match key {
        KeyValue::Number(_) => 0,
        KeyValue::Text(_) => 1,
        KeyValue::Array(_) => 2,
    }
}

fn key_compare(left: &KeyValue, right: &KeyValue) -> std::cmp::Ordering {
    let rank = key_rank(left).cmp(&key_rank(right));
    if rank != std::cmp::Ordering::Equal {
        return rank;
    }
    match (left, right) {
        (KeyValue::Number(a), KeyValue::Number(b)) => a.total_cmp(b),
        (KeyValue::Text(a), KeyValue::Text(b)) => a.encode_utf16().cmp(b.encode_utf16()),
        (KeyValue::Array(a), KeyValue::Array(b)) => {
            for (x, y) in a.iter().zip(b.iter()) {
                let ord = key_compare(x, y);
                if ord != std::cmp::Ordering::Equal {
                    return ord;
                }
            }
            a.len().cmp(&b.len())
        }
        _ => std::cmp::Ordering::Equal,
    }
}

fn tx_result_to_js(
    interp: &mut Interpreter,
    result: TxResult,
    backend: &Rc<dyn StorageBackend>,
    database: &str,
    meta: Option<&CursorMeta>,
    request: Option<JsObject>,
) -> FlowResult<JsValue> {
    match result {
        TxResult::Key(key) => Ok(key_to_value(interp, &key)),
        TxResult::Value(None) => Ok(JsValue::Undefined),
        TxResult::Value(Some(bytes)) => decode_record_value(interp, &bytes),
        TxResult::Entries(entries) => {
            let mut values = Vec::with_capacity(entries.len());
            for (_, bytes) in entries {
                values.push(decode_record_value(interp, &bytes)?);
            }
            Ok(interp.create_array(values))
        }
        TxResult::Keys(keys) => {
            let values: Vec<JsValue> = keys.iter().map(|key| key_to_value(interp, key)).collect();
            Ok(interp.create_array(values))
        }
        TxResult::Count(count) => Ok(JsValue::Number(count as f64)),
        TxResult::Cursor(entries) => {
            if entries.is_empty() {
                return Ok(JsValue::Null);
            }
            let Some(meta) = meta else {
                return Err(dom_error(
                    interp,
                    "InvalidStateError",
                    "cursor result has no cursor metadata",
                ));
            };
            make_cursor_object(
                interp,
                Rc::clone(backend),
                database.to_string(),
                meta,
                entries,
                request,
            )
        }
        TxResult::IndexRecords(records) => {
            let mut values = Vec::with_capacity(records.len());
            for record in records {
                values.push(decode_record_value(interp, &record.value)?);
            }
            Ok(interp.create_array(values))
        }
        TxResult::Done => Ok(JsValue::Undefined),
    }
}

fn commit_transaction(interp: &mut Interpreter, handle: &TxHandle) -> FlowResult<()> {
    let (backend, database, ops, requests, tx_obj) = {
        let mut state = handle.borrow_mut();
        if state.committed || state.aborted {
            return Ok(());
        }
        state.committed = true;
        (
            Rc::clone(&state.backend),
            state.database.clone(),
            std::mem::take(&mut state.ops),
            std::mem::take(&mut state.requests),
            state.tx.clone(),
        )
    };
    let tx_value = JsValue::Object(tx_obj.clone());
    match backend.idb_transaction(&database, ops) {
        Ok(results) => {
            let mut first_error: Option<FlowError> = None;
            for (index, request) in requests.iter().enumerate() {
                let result = results.get(index).cloned().unwrap_or(TxResult::Done);
                let request_value = JsValue::Object(request.request.clone());
                let request_for_cursor = Some(request.request.clone());
                let value = match tx_result_to_js(
                    interp,
                    result,
                    &backend,
                    &database,
                    request.cursor.as_ref(),
                    request_for_cursor,
                ) {
                    Ok(value) => value,
                    Err(err) => {
                        if first_error.is_none() {
                            first_error = Some(err);
                        }
                        JsValue::Undefined
                    }
                };
                request.request.set("result", value);
                request.request.set("error", JsValue::Null);
                request
                    .request
                    .set("readyState", JsValue::String("done".to_string()));
                if let Err(err) = fire_handler(interp, &request_value, "onsuccess", "success") {
                    if first_error.is_none() {
                        first_error = Some(err);
                    }
                }
            }
            if let Err(err) = fire_handler(interp, &tx_value, "oncomplete", "complete") {
                if first_error.is_none() {
                    first_error = Some(err);
                }
            }
            match first_error {
                Some(err) => Err(err),
                None => Ok(()),
            }
        }
        Err(failure) => {
            let reason = dom_error_value(interp, &failure.name, &failure.message);
            for request in &requests {
                let request_value = JsValue::Object(request.request.clone());
                request.request.set("result", JsValue::Undefined);
                request.request.set("error", reason.clone());
                request
                    .request
                    .set("readyState", JsValue::String("done".to_string()));
                let _ = fire_handler(interp, &request_value, "onerror", "error");
            }
            tx_obj.set("error", reason);
            let _ = fire_handler(interp, &tx_value, "onerror", "error");
            let _ = fire_handler(interp, &tx_value, "onabort", "abort");
            Ok(())
        }
    }
}

fn push_tx_request(
    interp: &mut Interpreter,
    handle: &TxHandle,
    op: TxOp,
    cursor: Option<CursorMeta>,
) -> FlowResult<JsValue> {
    let request = make_request("IDBRequest");
    let mut should_schedule = false;
    {
        let mut state = handle.borrow_mut();
        if state.committed || state.aborted {
            return Err(dom_error(
                interp,
                "TransactionInactiveError",
                "transaction is no longer active",
            ));
        }
        state.ops.push(op);
        state.requests.push(TxRequest {
            request: request.clone(),
            cursor,
        });
        if !state.scheduled {
            state.scheduled = true;
            should_schedule = true;
        }
    }
    if should_schedule {
        let handle = Rc::clone(handle);
        let trigger = interp.make_native("idbCommit", 0, move |interp, _this, _args, _new| {
            commit_transaction(interp, &handle)?;
            Ok(JsValue::Undefined)
        });
        interp.enqueue_job(Job::Call {
            func: trigger,
            this: JsValue::Undefined,
            args: Vec::new(),
        });
    }
    Ok(JsValue::Object(request))
}

fn make_tx_index(interp: &mut Interpreter, handle: &TxHandle, store: &str, index: &str) -> JsValue {
    let obj = JsObject::new("IDBIndex");
    obj.set("name", JsValue::String(index.to_string()));
    obj.set("objectStore", JsValue::String(store.to_string()));

    let request_method =
        |interp: &mut Interpreter,
         name: &'static str,
         build: fn(&mut Interpreter, &[JsValue], &str, &str) -> FlowResult<TxOp>|
         -> JsValue {
            let handle = Rc::clone(handle);
            let store_name = store.to_string();
            let index_name = index.to_string();
            interp.make_native(name, 1, move |interp, _this, args, _new| {
                let op = build(interp, &args, &store_name, &index_name)?;
                push_tx_request(interp, &handle, op, None)
            })
        };
    fn build_get(
        interp: &mut Interpreter,
        args: &[JsValue],
        store: &str,
        index: &str,
    ) -> FlowResult<TxOp> {
        let key = value_to_key(interp, &first_arg(args))?;
        Ok(TxOp::IndexGet {
            store: store.to_string(),
            index: index.to_string(),
            key,
        })
    }
    fn build_all(
        interp: &mut Interpreter,
        args: &[JsValue],
        store: &str,
        index: &str,
    ) -> FlowResult<TxOp> {
        let range = parse_range(interp, args.first())?;
        Ok(TxOp::IndexGetAll {
            store: store.to_string(),
            index: index.to_string(),
            range,
        })
    }
    fn build_keys(
        interp: &mut Interpreter,
        args: &[JsValue],
        store: &str,
        index: &str,
    ) -> FlowResult<TxOp> {
        let range = parse_range(interp, args.first())?;
        Ok(TxOp::IndexGetAllKeys {
            store: store.to_string(),
            index: index.to_string(),
            range,
        })
    }
    fn build_count(
        interp: &mut Interpreter,
        args: &[JsValue],
        store: &str,
        index: &str,
    ) -> FlowResult<TxOp> {
        let range = parse_range(interp, args.first())?;
        Ok(TxOp::IndexCount {
            store: store.to_string(),
            index: index.to_string(),
            range,
        })
    }
    obj.set("get", request_method(interp, "get", build_get));
    obj.set("getAll", request_method(interp, "getAll", build_all));
    obj.set(
        "getAllKeys",
        request_method(interp, "getAllKeys", build_keys),
    );
    obj.set("count", request_method(interp, "count", build_count));

    let handle_cursor = Rc::clone(handle);
    let store_cursor = store.to_string();
    let index_cursor = index.to_string();
    let open_cursor = interp.make_native("openCursor", 2, move |interp, _this, args, _new| {
        let range = parse_range(interp, args.first())?;
        let direction = parse_direction(interp, args.get(1))?;
        let meta = CursorMeta {
            store: store_cursor.clone(),
            key_only: false,
        };
        push_tx_request(
            interp,
            &handle_cursor,
            TxOp::OpenCursor {
                store: store_cursor.clone(),
                index: Some(index_cursor.clone()),
                range,
                direction,
                key_only: false,
            },
            Some(meta),
        )
    });
    obj.set("openCursor", open_cursor);

    let handle_key_cursor = Rc::clone(handle);
    let store_key_cursor = store.to_string();
    let index_key_cursor = index.to_string();
    let open_key_cursor =
        interp.make_native("openKeyCursor", 2, move |interp, _this, args, _new| {
            let range = parse_range(interp, args.first())?;
            let direction = parse_direction(interp, args.get(1))?;
            let meta = CursorMeta {
                store: store_key_cursor.clone(),
                key_only: true,
            };
            push_tx_request(
                interp,
                &handle_key_cursor,
                TxOp::OpenCursor {
                    store: store_key_cursor.clone(),
                    index: Some(index_key_cursor.clone()),
                    range,
                    direction,
                    key_only: true,
                },
                Some(meta),
            )
        });
    obj.set("openKeyCursor", open_key_cursor);
    JsValue::Object(obj)
}

fn make_tx_store(interp: &mut Interpreter, handle: &TxHandle, store_name: &str) -> JsValue {
    let obj = JsObject::new("IDBObjectStore");
    obj.set("name", JsValue::String(store_name.to_string()));

    let handle_index = Rc::clone(handle);
    let store_for_index = store_name.to_string();
    let index_fn = interp.make_native("index", 1, move |interp, _this, args, _new| {
        let index_name = arg_string(interp, &args, 0)?;
        Ok(make_tx_index(
            interp,
            &handle_index,
            &store_for_index,
            &index_name,
        ))
    });
    obj.set("index", index_fn);

    let handle_put = Rc::clone(handle);
    let store_put = store_name.to_string();
    let put_fn = interp.make_native("put", 2, move |interp, _this, args, _new| {
        let value = encode_record_value(interp, &first_arg(&args))?;
        let key = match args.get(1) {
            Some(key_value) if !matches!(key_value, JsValue::Undefined) => {
                Some(value_to_key(interp, key_value)?)
            }
            _ => None,
        };
        let op = TxOp::Put {
            store: store_put.clone(),
            key,
            value,
        };
        push_tx_request(interp, &handle_put, op, None)
    });
    obj.set("put", put_fn);

    let handle_add = Rc::clone(handle);
    let store_add = store_name.to_string();
    let add_fn = interp.make_native("add", 2, move |interp, _this, args, _new| {
        let value = encode_record_value(interp, &first_arg(&args))?;
        let key = match args.get(1) {
            Some(key_value) if !matches!(key_value, JsValue::Undefined) => {
                Some(value_to_key(interp, key_value)?)
            }
            _ => None,
        };
        let op = TxOp::Add {
            store: store_add.clone(),
            key,
            value,
        };
        push_tx_request(interp, &handle_add, op, None)
    });
    obj.set("add", add_fn);

    let handle_get = Rc::clone(handle);
    let store_get = store_name.to_string();
    let get_fn = interp.make_native("get", 1, move |interp, _this, args, _new| {
        let key = value_to_key(interp, &first_arg(&args))?;
        push_tx_request(
            interp,
            &handle_get,
            TxOp::Get {
                store: store_get.clone(),
                key,
            },
            None,
        )
    });
    obj.set("get", get_fn);

    let handle_get_all = Rc::clone(handle);
    let store_get_all = store_name.to_string();
    let get_all_fn = interp.make_native("getAll", 1, move |interp, _this, args, _new| {
        let range = parse_range(interp, args.first())?;
        push_tx_request(
            interp,
            &handle_get_all,
            TxOp::GetAll {
                store: store_get_all.clone(),
                range,
            },
            None,
        )
    });
    obj.set("getAll", get_all_fn);

    let handle_get_all_keys = Rc::clone(handle);
    let store_get_all_keys = store_name.to_string();
    let get_all_keys_fn = interp.make_native("getAllKeys", 1, move |interp, _this, args, _new| {
        let range = parse_range(interp, args.first())?;
        push_tx_request(
            interp,
            &handle_get_all_keys,
            TxOp::GetAllKeys {
                store: store_get_all_keys.clone(),
                range,
            },
            None,
        )
    });
    obj.set("getAllKeys", get_all_keys_fn);

    let handle_count = Rc::clone(handle);
    let store_count = store_name.to_string();
    let count_fn = interp.make_native("count", 1, move |interp, _this, args, _new| {
        let range = parse_range(interp, args.first())?;
        push_tx_request(
            interp,
            &handle_count,
            TxOp::Count {
                store: store_count.clone(),
                range,
            },
            None,
        )
    });
    obj.set("count", count_fn);

    let handle_delete = Rc::clone(handle);
    let store_delete = store_name.to_string();
    let delete_fn = interp.make_native("delete", 1, move |interp, _this, args, _new| {
        let key = value_to_key(interp, &first_arg(&args))?;
        push_tx_request(
            interp,
            &handle_delete,
            TxOp::Delete {
                store: store_delete.clone(),
                key,
            },
            None,
        )
    });
    obj.set("delete", delete_fn);

    let handle_clear = Rc::clone(handle);
    let store_clear = store_name.to_string();
    let clear_fn = interp.make_native("clear", 0, move |interp, _this, _args, _new| {
        push_tx_request(
            interp,
            &handle_clear,
            TxOp::Clear {
                store: store_clear.clone(),
            },
            None,
        )
    });
    obj.set("clear", clear_fn);

    let handle_cursor = Rc::clone(handle);
    let store_cursor = store_name.to_string();
    let open_cursor_fn = interp.make_native("openCursor", 2, move |interp, _this, args, _new| {
        let range = parse_range(interp, args.first())?;
        let direction = parse_direction(interp, args.get(1))?;
        let meta = CursorMeta {
            store: store_cursor.clone(),
            key_only: false,
        };
        push_tx_request(
            interp,
            &handle_cursor,
            TxOp::OpenCursor {
                store: store_cursor.clone(),
                index: None,
                range,
                direction,
                key_only: false,
            },
            Some(meta),
        )
    });
    obj.set("openCursor", open_cursor_fn);

    let handle_key_cursor = Rc::clone(handle);
    let store_key_cursor = store_name.to_string();
    let open_key_cursor_fn =
        interp.make_native("openKeyCursor", 2, move |interp, _this, args, _new| {
            let range = parse_range(interp, args.first())?;
            let direction = parse_direction(interp, args.get(1))?;
            let meta = CursorMeta {
                store: store_key_cursor.clone(),
                key_only: true,
            };
            push_tx_request(
                interp,
                &handle_key_cursor,
                TxOp::OpenCursor {
                    store: store_key_cursor.clone(),
                    index: None,
                    range,
                    direction,
                    key_only: true,
                },
                Some(meta),
            )
        });
    obj.set("openKeyCursor", open_key_cursor_fn);
    JsValue::Object(obj)
}

fn make_upgrade_store(
    interp: &mut Interpreter,
    backend: Rc<dyn StorageBackend>,
    database: &str,
    store_name: &str,
    meta: StoreMeta,
) -> JsValue {
    let obj = JsObject::new("IDBObjectStore");
    obj.set("name", JsValue::String(store_name.to_string()));
    obj.set(
        "keyPath",
        meta.key_path
            .as_ref()
            .map_or(JsValue::Null, |path| JsValue::String(path.clone())),
    );
    obj.set("autoIncrement", JsValue::Bool(meta.auto_increment));

    let create_backend = Rc::clone(&backend);
    let create_database = database.to_string();
    let create_store = store_name.to_string();
    let create_index = interp.make_native("createIndex", 3, move |interp, _this, args, _new| {
        let name = arg_string(interp, &args, 0)?;
        let key_path_value = args.get(1).cloned().unwrap_or(JsValue::Undefined);
        let key_path = match &key_path_value {
            JsValue::String(text) => text.clone(),
            _ => {
                return Err(dom_error(
                    interp,
                    "TypeError",
                    "index keyPath must be a string",
                ))
            }
        };
        let options = args.get(2).cloned().unwrap_or(JsValue::Undefined);
        let unique = truthy_option(interp, &options, "unique")?;
        let multi_entry = truthy_option(interp, &options, "multiEntry")?;
        match create_backend.idb_create_index(
            &create_database,
            &create_store,
            &name,
            IndexOptions {
                key_path,
                unique,
                multi_entry,
            },
        ) {
            Ok(()) => {
                let index_obj = JsObject::new("IDBIndex");
                index_obj.set("name", JsValue::String(name));
                Ok(JsValue::Object(index_obj))
            }
            Err(failure) => Err(throw_failure(interp, failure)),
        }
    });
    obj.set("createIndex", create_index);

    let delete_backend = Rc::clone(&backend);
    let delete_database = database.to_string();
    let delete_store = store_name.to_string();
    let delete_index = interp.make_native("deleteIndex", 1, move |interp, _this, args, _new| {
        let name = arg_string(interp, &args, 0)?;
        match delete_backend.idb_delete_index(&delete_database, &delete_store, &name) {
            Ok(()) => Ok(JsValue::Undefined),
            Err(failure) => Err(throw_failure(interp, failure)),
        }
    });
    obj.set("deleteIndex", delete_index);

    let index_names_backend = Rc::clone(&backend);
    let index_names_database = database.to_string();
    let index_names_store = store_name.to_string();
    let index_names_getter =
        interp.make_native("get indexNames", 0, move |interp, _this, _args, _new| {
            match index_names_backend.idb_list_indexes(&index_names_database, &index_names_store) {
                Ok(names) => Ok(JsValue::Object({
                    let arr = JsObject::new("Array");
                    for (i, name) in names.iter().enumerate() {
                        arr.set(i.to_string(), JsValue::String(name.clone()));
                    }
                    arr.define_descriptor(
                        "length",
                        PropDesc::data_attrs(
                            JsValue::Number(names.len() as f64),
                            true,
                            false,
                            true,
                        ),
                    );
                    arr
                })),
                Err(failure) => Err(throw_failure(interp, failure)),
            }
        });
    obj.define_descriptor(
        "indexNames",
        PropDesc::accessor(Some(index_names_getter), None, false, true),
    );
    JsValue::Object(obj)
}

fn make_database_object(
    interp: &mut Interpreter,
    backend: Rc<dyn StorageBackend>,
    state: DatabaseState,
) -> JsValue {
    let obj = JsObject::new("IDBDatabase");
    obj.set("name", JsValue::String(state.name.clone()));
    obj.set("version", JsValue::Number(state.version as f64));
    obj.set("onversionchange", JsValue::Null);
    obj.set("onblocked", JsValue::Null);
    obj.set("onclose", JsValue::Null);

    let names_getter_backend = Rc::clone(&backend);
    let names_getter_database = state.name.clone();
    let names_getter = interp.make_native(
        "get objectStoreNames",
        0,
        move |interp, _this, _args, _new| {
            let names = match names_getter_backend.idb_list_stores(&names_getter_database) {
                Ok(names) => names,
                Err(failure) => return Err(throw_failure(interp, failure)),
            };
            let arr = JsObject::new("Array");
            for (index, name) in names.iter().enumerate() {
                arr.set(index.to_string(), JsValue::String(name.clone()));
            }
            arr.define_descriptor(
                "length",
                PropDesc::data_attrs(JsValue::Number(names.len() as f64), true, false, true),
            );
            Ok(JsValue::Object(arr))
        },
    );
    obj.define_descriptor(
        "objectStoreNames",
        PropDesc::accessor(Some(names_getter), None, false, true),
    );

    let create_backend = Rc::clone(&backend);
    let create_state = state.clone();
    let create_object_store =
        interp.make_native("createObjectStore", 2, move |interp, _this, args, _new| {
            let name = arg_string(interp, &args, 0)?;
            let options = args.get(1).cloned().unwrap_or(JsValue::Undefined);
            let auto_increment = truthy_option(interp, &options, "autoIncrement")?;
            let key_path = match options.as_object() {
                Some(_) => {
                    let raw = interp.get_property(&options, "keyPath")?;
                    match raw {
                        JsValue::String(path) => Some(path),
                        JsValue::Undefined | JsValue::Null => None,
                        _ => {
                            return Err(dom_error(
                                interp,
                                "TypeError",
                                "keyPath must be a string in this subset",
                            ))
                        }
                    }
                }
                None => None,
            };
            match create_backend.idb_create_store(
                &create_state.name,
                &name,
                StoreOptions {
                    auto_increment,
                    key_path: key_path.clone(),
                },
            ) {
                Ok(()) => {
                    let meta = StoreMeta {
                        key_path,
                        auto_increment,
                    };
                    create_state
                        .stores
                        .borrow_mut()
                        .insert(name.clone(), meta.clone());
                    Ok(make_upgrade_store(
                        interp,
                        Rc::clone(&create_backend),
                        &create_state.name,
                        &name,
                        meta,
                    ))
                }
                Err(failure) => Err(throw_failure(interp, failure)),
            }
        });
    obj.set("createObjectStore", create_object_store);

    let delete_backend = Rc::clone(&backend);
    let delete_state = state.clone();
    let delete_object_store =
        interp.make_native("deleteObjectStore", 1, move |interp, _this, args, _new| {
            let name = arg_string(interp, &args, 0)?;
            match delete_backend.idb_delete_store(&delete_state.name, &name) {
                Ok(()) => {
                    delete_state.stores.borrow_mut().remove(&name);
                    Ok(JsValue::Undefined)
                }
                Err(failure) => Err(throw_failure(interp, failure)),
            }
        });
    obj.set("deleteObjectStore", delete_object_store);

    let tx_backend = Rc::clone(&backend);
    let tx_state = state.clone();
    let transaction = interp.make_native("transaction", 2, move |interp, _this, args, _new| {
        let stores_value = first_arg(&args);
        let store_names: Rc<Vec<String>> = Rc::new(if interp.is_array_value(&stores_value) {
            let items = interp.array_like_values(&stores_value)?;
            let mut names = Vec::with_capacity(items.len());
            for item in items {
                names.push(interp.to_js_string(&item)?);
            }
            names
        } else {
            vec![interp.to_js_string(&stores_value)?]
        });
        let mode_value = args.get(1).cloned().unwrap_or(JsValue::Undefined);
        let mode = if matches!(mode_value, JsValue::Undefined) {
            "readonly".to_string()
        } else {
            interp.to_js_string(&mode_value)?
        };
        if !matches!(mode.as_str(), "readonly" | "readwrite" | "versionchange") {
            return Err(dom_error(
                interp,
                "TypeError",
                format!("invalid transaction mode \"{mode}\""),
            ));
        }
        let tx_obj = JsObject::new("IDBTransaction");
        tx_obj.set("mode", JsValue::String(mode));
        tx_obj.set("error", JsValue::Null);
        tx_obj.set("oncomplete", JsValue::Null);
        tx_obj.set("onerror", JsValue::Null);
        tx_obj.set("onabort", JsValue::Null);
        let handle: TxHandle = Rc::new(RefCell::new(TxState {
            backend: Rc::clone(&tx_backend),
            database: tx_state.name.clone(),
            ops: Vec::new(),
            requests: Vec::new(),
            tx: tx_obj.clone(),
            scheduled: false,
            committed: false,
            aborted: false,
        }));
        // Schedule the transaction's commit microtask now so a
        // zero-request transaction still completes asynchronously
        // and requests added in the same synchronous turn join it.
        {
            let mut tx = handle.borrow_mut();
            tx.scheduled = true;
        }
        let handle_object_store = Rc::clone(&handle);
        let scoped_stores = Rc::clone(&store_names);
        let object_store =
            interp.make_native("objectStore", 1, move |interp, _this, args, _new| {
                let name = arg_string(interp, &args, 0)?;
                if !scoped_stores.contains(&name) {
                    return Err(dom_error(
                        interp,
                        "NotFoundError",
                        format!("object store \"{name}\" is not in this transaction's scope"),
                    ));
                }
                Ok(make_tx_store(interp, &handle_object_store, &name))
            });
        tx_obj.set("objectStore", object_store);

        let abort_handle = Rc::clone(&handle);
        let abort = interp.make_native("abort", 0, move |_interp, _this, _args, _new| {
            abort_handle.borrow_mut().aborted = true;
            Ok(JsValue::Undefined)
        });
        tx_obj.set("abort", abort);

        let commit_handle = Rc::clone(&handle);
        let trigger = interp.make_native("idbCommit", 0, move |interp, _this, _args, _new| {
            commit_transaction(interp, &commit_handle)?;
            Ok(JsValue::Undefined)
        });
        interp.enqueue_job(Job::Call {
            func: trigger,
            this: JsValue::Undefined,
            args: Vec::new(),
        });
        Ok(JsValue::Object(tx_obj))
    });
    obj.set("transaction", transaction);

    let close = interp.make_native("close", 0, move |_interp, _this, _args, _new| {
        Ok(JsValue::Undefined)
    });
    obj.set("close", close);
    JsValue::Object(obj)
}

fn install_indexed_db(interp: &mut Interpreter, backend: Rc<dyn StorageBackend>) {
    // IDBKeyRange constructor + static helpers.
    let range_proto = JsObject::with_prototype(
        "IDBKeyRangePrototype",
        Some(interp.object_prototype_value()),
    );
    let range_ctor = interp.make_native("IDBKeyRange", 0, |interp, _this, _args, _new| {
        Err(dom_error(
            interp,
            "TypeError",
            "IDBKeyRange cannot be constructed directly; use its static methods",
        ))
    });
    let only_proto = range_proto.clone();
    let only = interp.make_native("only", 1, move |interp, _this, args, _new| {
        let key = value_to_key(interp, &first_arg(&args))?;
        let obj =
            JsObject::with_prototype("IDBKeyRange", Some(JsValue::Object(only_proto.clone())));
        obj.set("lower", key_to_value(interp, &key));
        obj.set("upper", key_to_value(interp, &key));
        obj.set("lowerOpen", JsValue::Bool(false));
        obj.set("upperOpen", JsValue::Bool(false));
        Ok(JsValue::Object(obj))
    });
    let lower_proto = range_proto.clone();
    let lower_bound = interp.make_native("lowerBound", 2, move |interp, _this, args, _new| {
        let lower = value_to_key(interp, &first_arg(&args))?;
        let open = match args.get(1) {
            Some(JsValue::Number(n)) => *n != 0.0 && !n.is_nan(),
            Some(JsValue::Bool(flag)) => *flag,
            Some(JsValue::Undefined) | Some(JsValue::Null) | None => false,
            _ => true,
        };
        let obj =
            JsObject::with_prototype("IDBKeyRange", Some(JsValue::Object(lower_proto.clone())));
        obj.set("lower", key_to_value(interp, &lower));
        obj.set("upper", JsValue::Undefined);
        obj.set("lowerOpen", JsValue::Bool(open));
        obj.set("upperOpen", JsValue::Bool(false));
        Ok(JsValue::Object(obj))
    });
    let upper_proto = range_proto.clone();
    let upper_bound = interp.make_native("upperBound", 2, move |interp, _this, args, _new| {
        let upper = value_to_key(interp, &first_arg(&args))?;
        let open = match args.get(1) {
            Some(JsValue::Number(n)) => *n != 0.0 && !n.is_nan(),
            Some(JsValue::Bool(flag)) => *flag,
            Some(JsValue::Undefined) | Some(JsValue::Null) | None => false,
            _ => true,
        };
        let obj =
            JsObject::with_prototype("IDBKeyRange", Some(JsValue::Object(upper_proto.clone())));
        obj.set("lower", JsValue::Undefined);
        obj.set("upper", key_to_value(interp, &upper));
        obj.set("lowerOpen", JsValue::Bool(false));
        obj.set("upperOpen", JsValue::Bool(open));
        Ok(JsValue::Object(obj))
    });
    let bound_proto = range_proto.clone();
    let bound = interp.make_native("bound", 4, move |interp, _this, args, _new| {
        let lower = value_to_key(interp, &first_arg(&args))?;
        let upper = value_to_key(interp, &args.get(1).cloned().unwrap_or(JsValue::Undefined))?;
        let lower_open = match args.get(2) {
            Some(JsValue::Number(n)) => *n != 0.0 && !n.is_nan(),
            Some(JsValue::Bool(flag)) => *flag,
            Some(JsValue::Undefined) | Some(JsValue::Null) | None => false,
            _ => true,
        };
        let upper_open = match args.get(3) {
            Some(JsValue::Number(n)) => *n != 0.0 && !n.is_nan(),
            Some(JsValue::Bool(flag)) => *flag,
            Some(JsValue::Undefined) | Some(JsValue::Null) | None => false,
            _ => true,
        };
        let ord = key_compare(&lower, &upper);
        if ord == std::cmp::Ordering::Greater
            || (ord == std::cmp::Ordering::Equal && (lower_open || upper_open))
        {
            return Err(dom_error(
                interp,
                "DataError",
                "lower key is greater than upper key",
            ));
        }
        let obj =
            JsObject::with_prototype("IDBKeyRange", Some(JsValue::Object(bound_proto.clone())));
        obj.set("lower", key_to_value(interp, &lower));
        obj.set("upper", key_to_value(interp, &upper));
        obj.set("lowerOpen", JsValue::Bool(lower_open));
        obj.set("upperOpen", JsValue::Bool(upper_open));
        Ok(JsValue::Object(obj))
    });
    if let Some(ctor_obj) = range_ctor.as_object() {
        ctor_obj.set("only", only);
        ctor_obj.set("lowerBound", lower_bound);
        ctor_obj.set("upperBound", upper_bound);
        ctor_obj.set("bound", bound);
        ctor_obj.set("prototype", JsValue::Object(range_proto));
    }
    interp.define_global("IDBKeyRange", range_ctor);

    // indexedDB object.
    let idb = JsObject::new("IDBFactory");
    let open_backend = Rc::clone(&backend);
    let open = interp.make_native("open", 2, move |interp, _this, args, _new| {
        let name = arg_string(interp, &args, 0)?;
        let version = match args.get(1) {
            Some(value) if !matches!(value, JsValue::Undefined | JsValue::Null) => {
                let number = interp.to_number_value(value)?;
                if !number.is_finite() || number < 1.0 || number.fract() != 0.0 {
                    return Err(dom_error(
                        interp,
                        "TypeError",
                        "database version must be a positive integer",
                    ));
                }
                Some(number as u64)
            }
            _ => None,
        };
        let request = make_request("IDBOpenDBRequest");
        request.set("onupgradeneeded", JsValue::Null);
        request.set("onblocked", JsValue::Null);
        let request_value = JsValue::Object(request.clone());
        match open_backend.idb_open(&name, version) {
            Ok(info) => {
                let stores = Rc::new(RefCell::new(HashMap::new()));
                if let Ok(names) = open_backend.idb_list_stores(&name) {
                    let mut guard = stores.borrow_mut();
                    for store_name in names {
                        guard.insert(
                            store_name,
                            StoreMeta {
                                key_path: None,
                                auto_increment: false,
                            },
                        );
                    }
                }
                let db_value = make_database_object(
                    interp,
                    Rc::clone(&open_backend),
                    DatabaseState {
                        name: name.clone(),
                        version: info.version,
                        stores,
                    },
                );
                request.set("result", db_value.clone());
                request.set("readyState", JsValue::String("done".to_string()));
                let upgrade = info.old_version != Some(info.version);
                let trigger_request_value = request_value.clone();
                let trigger =
                    interp.make_native("idbOpen", 0, move |interp, _this, _args, _new| {
                        if upgrade {
                            fire_handler(
                                interp,
                                &trigger_request_value,
                                "onupgradeneeded",
                                "upgradeneeded",
                            )?;
                        }
                        fire_handler(interp, &trigger_request_value, "onsuccess", "success")?;
                        Ok(JsValue::Undefined)
                    });
                interp.enqueue_job(Job::Call {
                    func: trigger,
                    this: JsValue::Undefined,
                    args: Vec::new(),
                });
                Ok(request_value)
            }
            Err(failure) => {
                let reason = dom_error_value(interp, &failure.name, &failure.message);
                request.set("error", reason);
                request.set("readyState", JsValue::String("done".to_string()));
                let trigger_request_value = request_value.clone();
                let trigger =
                    interp.make_native("idbOpenError", 0, move |interp, _this, _args, _new| {
                        fire_handler(interp, &trigger_request_value, "onerror", "error")?;
                        Ok(JsValue::Undefined)
                    });
                interp.enqueue_job(Job::Call {
                    func: trigger,
                    this: JsValue::Undefined,
                    args: Vec::new(),
                });
                Ok(request_value)
            }
        }
    });
    idb.set("open", open);

    let delete_backend = Rc::clone(&backend);
    let delete_database =
        interp.make_native("deleteDatabase", 1, move |interp, _this, args, _new| {
            let name = arg_string(interp, &args, 0)?;
            let request = make_request("IDBOpenDBRequest");
            let request_value = JsValue::Object(request.clone());
            match delete_backend.idb_delete_database(&name) {
                Ok(()) => {
                    request.set("readyState", JsValue::String("done".to_string()));
                    let trigger_request_value = request_value.clone();
                    let trigger =
                        interp.make_native("idbDelete", 0, move |interp, _this, _args, _new| {
                            fire_handler(interp, &trigger_request_value, "onsuccess", "success")?;
                            Ok(JsValue::Undefined)
                        });
                    interp.enqueue_job(Job::Call {
                        func: trigger,
                        this: JsValue::Undefined,
                        args: Vec::new(),
                    });
                }
                Err(failure) => {
                    request.set(
                        "error",
                        dom_error_value(interp, &failure.name, &failure.message),
                    );
                    request.set("readyState", JsValue::String("done".to_string()));
                    let trigger_request_value = request_value.clone();
                    let trigger = interp.make_native(
                        "idbDeleteError",
                        0,
                        move |interp, _this, _args, _new| {
                            fire_handler(interp, &trigger_request_value, "onerror", "error")?;
                            Ok(JsValue::Undefined)
                        },
                    );
                    interp.enqueue_job(Job::Call {
                        func: trigger,
                        this: JsValue::Undefined,
                        args: Vec::new(),
                    });
                }
            }
            Ok(request_value)
        });
    idb.set("deleteDatabase", delete_database);

    let databases_backend = Rc::clone(&backend);
    let databases =
        interp.make_native(
            "databases",
            0,
            move |interp, _this, _args, _new| match databases_backend.idb_list_databases() {
                Ok(names) => {
                    let mut entries = Vec::with_capacity(names.len());
                    for name in names {
                        let entry = JsObject::new("Object");
                        entry.set("name", JsValue::String(name));
                        entries.push(JsValue::Object(entry));
                    }
                    Ok(resolved_promise(interp, interp.create_array(entries)))
                }
                Err(failure) => Ok(fight_promise_failure(interp, failure)),
            },
        );
    idb.set("databases", databases);
    interp.define_global("indexedDB", JsValue::Object(idb));
}

// ---------------------------------------------------------------------
// OPFS and navigator.storage
// ---------------------------------------------------------------------

fn join_path(parent: &str, name: &str) -> String {
    if parent.is_empty() {
        name.to_string()
    } else {
        format!("{parent}/{name}")
    }
}

fn valid_handle_name(interp: &Interpreter, name: &str) -> FlowResult<()> {
    if name.is_empty() || name == "." || name == ".." || name.contains('/') || name.contains('\0') {
        return Err(dom_error(
            interp,
            "TypeError",
            format!("invalid OPFS entry name \"{name}\""),
        ));
    }
    Ok(())
}

fn make_file_object(interp: &mut Interpreter, name: String, bytes: Rc<Vec<u8>>) -> JsValue {
    let obj = JsObject::new("File");
    obj.set("name", JsValue::String(name));
    obj.set("size", JsValue::Number(bytes.len() as f64));
    obj.set("type", JsValue::String(String::new()));
    obj.set("lastModified", JsValue::Number(0.0));

    let text_bytes = Rc::clone(&bytes);
    let text = interp.make_native("text", 0, move |interp, _this, _args, _new| {
        let value = String::from_utf8_lossy(&text_bytes).into_owned();
        Ok(resolved_promise(interp, JsValue::String(value)))
    });
    obj.set("text", text);

    let array_bytes = Rc::clone(&bytes);
    let array_buffer = interp.make_native("arrayBuffer", 0, move |interp, _this, _args, _new| {
        let values: Vec<JsValue> = array_bytes
            .iter()
            .map(|byte| JsValue::Number(f64::from(*byte)))
            .collect();
        let array = interp.create_array(values);
        Ok(resolved_promise(interp, array))
    });
    obj.set("arrayBuffer", array_buffer);
    JsValue::Object(obj)
}

fn make_file_handle(
    interp: &mut Interpreter,
    backend: Rc<dyn StorageBackend>,
    path: String,
    name: String,
) -> JsValue {
    let obj = JsObject::new("FileSystemFileHandle");
    obj.set("kind", JsValue::String("file".to_string()));
    obj.set("name", JsValue::String(name));

    let get_file_backend = Rc::clone(&backend);
    let get_file_path = path.clone();
    let get_file_name = obj.get("name").unwrap_or(JsValue::String(String::new()));
    let get_file = interp.make_native("getFile", 0, move |interp, _this, _args, _new| {
        let name = match &get_file_name {
            JsValue::String(text) => text.clone(),
            _ => String::new(),
        };
        match get_file_backend.opfs_read_file(&get_file_path) {
            Ok(bytes) => {
                let file = make_file_object(interp, name, Rc::new(bytes));
                Ok(resolved_promise(interp, file))
            }
            Err(failure) => Ok(fight_promise_failure(interp, failure)),
        }
    });
    obj.set("getFile", get_file);

    let writable_backend = Rc::clone(&backend);
    let writable_path = path.clone();
    let create_writable =
        interp.make_native("createWritable", 0, move |interp, _this, _args, _new| {
            let buffer = Rc::new(RefCell::new(Vec::<u8>::new()));
            let writable = JsObject::new("FileSystemWritableFileStream");
            let write_buffer = Rc::clone(&buffer);
            let write_fn = interp.make_native("write", 1, move |interp, _this, args, _new| {
                let chunk = first_arg(&args);
                let bytes = match &chunk {
                    JsValue::String(text) => text.as_bytes().to_vec(),
                    JsValue::Number(_) | JsValue::Bool(_) | JsValue::Null | JsValue::Undefined => {
                        return Ok(rejected_promise(
                            interp,
                            "TypeError",
                            "writable.write expects a string or byte array in this subset",
                        ));
                    }
                    _ if interp.is_array_value(&chunk) => {
                        let items = interp.array_like_values(&chunk)?;
                        let mut out = Vec::with_capacity(items.len());
                        for item in items {
                            let number = interp.to_number_value(&item)?;
                            if !number.is_finite()
                                || !(0.0..=255.0).contains(&number)
                                || number.fract() != 0.0
                            {
                                return Err(dom_error(
                                    interp,
                                    "TypeError",
                                    "byte array values must be integers 0..255",
                                ));
                            }
                            out.push(number as u8);
                        }
                        out
                    }
                    _ => {
                        return Ok(rejected_promise(
                            interp,
                            "TypeError",
                            "writable.write expects a string or byte array in this subset",
                        ));
                    }
                };
                write_buffer.borrow_mut().extend_from_slice(&bytes);
                Ok(resolved_promise(interp, JsValue::Undefined))
            });
            writable.set("write", write_fn);

            let close_buffer = Rc::clone(&buffer);
            let close_backend = Rc::clone(&writable_backend);
            let close_path = writable_path.clone();
            let close = interp.make_native("close", 0, move |interp, _this, _args, _new| {
                let bytes = close_buffer.borrow().clone();
                match close_backend.opfs_write_file(&close_path, bytes) {
                    Ok(()) => Ok(resolved_promise(interp, JsValue::Undefined)),
                    Err(failure) => Ok(fight_promise_failure(interp, failure)),
                }
            });
            writable.set("close", close);

            let abort_buffer = Rc::clone(&buffer);
            let abort = interp.make_native("abort", 0, move |interp, _this, _args, _new| {
                abort_buffer.borrow_mut().clear();
                Ok(resolved_promise(interp, JsValue::Undefined))
            });
            writable.set("abort", abort);

            let writable_value = JsValue::Object(writable);
            let promise = create_promise(interp);
            resolve_promise(interp, &promise, writable_value);
            Ok(promise)
        });
    obj.set("createWritable", create_writable);

    let sync_backend = Rc::clone(&backend);
    let sync_path = path;
    let create_sync_access = interp.make_native(
        "createSyncAccessHandle",
        0,
        move |interp, _this, _args, _new| {
            let contents = match sync_backend.opfs_read_file(&sync_path) {
                Ok(bytes) => Rc::new(RefCell::new(bytes)),
                Err(failure) => return Ok(fight_promise_failure(interp, failure)),
            };
            let handle = JsObject::new("FileSystemSyncAccessHandle");
            let read_contents = Rc::clone(&contents);
            let read_fn = interp.make_native("read", 3, move |interp, _this, args, _new| {
                let buffer_value = first_arg(&args);
                let offset = match args.get(1) {
                    Some(value) if !matches!(value, JsValue::Undefined) => {
                        interp.to_number_value(value)? as usize
                    }
                    _ => 0,
                };
                if !interp.is_array_value(&buffer_value) {
                    return Err(dom_error(
                        interp,
                        "TypeError",
                        "sync read expects a byte array in this subset",
                    ));
                }
                let length = interp.array_like_values(&buffer_value)?.len();
                let data = read_contents.borrow();
                let end = (offset + length).min(data.len());
                let slice = if offset < data.len() {
                    &data[offset..end]
                } else {
                    &[]
                };
                for (index, byte) in slice.iter().enumerate() {
                    interp.set_property(
                        &buffer_value,
                        &index.to_string(),
                        JsValue::Number(f64::from(*byte)),
                    )?;
                }
                Ok(JsValue::Number(slice.len() as f64))
            });
            handle.set("read", read_fn);

            let write_contents = Rc::clone(&contents);
            let write_fn = interp.make_native("write", 2, move |interp, _this, args, _new| {
                let data_value = first_arg(&args);
                let offset = match args.get(1) {
                    Some(value) if !matches!(value, JsValue::Undefined) => {
                        interp.to_number_value(value)? as usize
                    }
                    _ => 0,
                };
                let bytes = if let JsValue::String(text) = &data_value {
                    text.as_bytes().to_vec()
                } else if interp.is_array_value(&data_value) {
                    let items = interp.array_like_values(&data_value)?;
                    let mut out = Vec::with_capacity(items.len());
                    for item in items {
                        let number = interp.to_number_value(&item)?;
                        if !number.is_finite()
                            || !(0.0..=255.0).contains(&number)
                            || number.fract() != 0.0
                        {
                            return Err(dom_error(
                                interp,
                                "TypeError",
                                "byte values must be 0..255",
                            ));
                        }
                        out.push(number as u8);
                    }
                    out
                } else {
                    return Err(dom_error(
                        interp,
                        "TypeError",
                        "sync write expects a string or byte array",
                    ));
                };
                let mut contents = write_contents.borrow_mut();
                if contents.len() < offset + bytes.len() {
                    contents.resize(offset + bytes.len(), 0);
                }
                contents[offset..offset + bytes.len()].copy_from_slice(&bytes);
                Ok(JsValue::Number(bytes.len() as f64))
            });
            handle.set("write", write_fn);

            let size_contents = Rc::clone(&contents);
            let get_size = interp.make_native("getSize", 0, move |_interp, _this, _args, _new| {
                Ok(JsValue::Number(size_contents.borrow().len() as f64))
            });
            handle.set("getSize", get_size);

            let truncate_contents = Rc::clone(&contents);
            let truncate = interp.make_native("truncate", 1, move |interp, _this, args, _new| {
                let size = interp.to_number_value(&first_arg(&args))?;
                if !size.is_finite() || size < 0.0 {
                    return Err(dom_error(
                        interp,
                        "TypeError",
                        "truncate size must be non-negative",
                    ));
                }
                truncate_contents.borrow_mut().resize(size as usize, 0);
                Ok(JsValue::Undefined)
            });
            handle.set("truncate", truncate);

            let flush_contents = Rc::clone(&contents);
            let flush_backend = Rc::clone(&sync_backend);
            let flush_path = sync_path.clone();
            let close_fn = interp.make_native("close", 0, move |interp, _this, _args, _new| {
                let bytes = flush_contents.borrow().clone();
                flush_backend
                    .opfs_write_file(&flush_path, bytes)
                    .map_err(|failure| throw_failure(interp, failure))?;
                Ok(JsValue::Undefined)
            });
            handle.set("close", close_fn);
            let flush = interp.make_native("flush", 0, move |_interp, _this, _args, _new| {
                Ok(JsValue::Undefined)
            });
            handle.set("flush", flush);

            let handle_value = JsValue::Object(handle);
            let promise_value = create_promise(interp);
            resolve_promise(interp, &promise_value, handle_value);
            Ok(promise_value)
        },
    );
    obj.set("createSyncAccessHandle", create_sync_access);
    JsValue::Object(obj)
}

fn make_directory_handle(
    interp: &mut Interpreter,
    backend: Rc<dyn StorageBackend>,
    path: String,
    name: String,
) -> JsValue {
    let obj = JsObject::new("FileSystemDirectoryHandle");
    obj.set("kind", JsValue::String("directory".to_string()));
    obj.set("name", JsValue::String(name));

    let dir_backend = Rc::clone(&backend);
    let dir_path = path.clone();
    let get_dir = interp.make_native("getDirectoryHandle", 2, move |interp, _this, args, _new| {
        let child_name = arg_string(interp, &args, 0)?;
        valid_handle_name(interp, &child_name)?;
        let options = args.get(1).cloned().unwrap_or(JsValue::Undefined);
        let create = truthy_option(interp, &options, "create")?;
        let child_path = join_path(&dir_path, &child_name);
        match dir_backend.opfs_stat(&child_path) {
            Ok(entry) => {
                if entry.kind == OpfsKind::File {
                    return Ok(rejected_promise(
                        interp,
                        "TypeMismatchError",
                        "the entry is a file, not a directory",
                    ));
                }
                let handle =
                    make_directory_handle(interp, Rc::clone(&dir_backend), child_path, child_name);
                Ok(resolved_promise(interp, handle))
            }
            Err(failure) if failure.name == "NotFoundError" && create => {
                match dir_backend.opfs_create_dir(&child_path) {
                    Ok(()) => {
                        let handle = make_directory_handle(
                            interp,
                            Rc::clone(&dir_backend),
                            child_path,
                            child_name,
                        );
                        Ok(resolved_promise(interp, handle))
                    }
                    Err(failure) => Ok(fight_promise_failure(interp, failure)),
                }
            }
            Err(failure) => Ok(fight_promise_failure(interp, failure)),
        }
    });
    obj.set("getDirectoryHandle", get_dir);

    let file_backend = Rc::clone(&backend);
    let file_path = path.clone();
    let get_file = interp.make_native("getFileHandle", 2, move |interp, _this, args, _new| {
        let child_name = arg_string(interp, &args, 0)?;
        valid_handle_name(interp, &child_name)?;
        let options = args.get(1).cloned().unwrap_or(JsValue::Undefined);
        let create = truthy_option(interp, &options, "create")?;
        let child_path = join_path(&file_path, &child_name);
        match file_backend.opfs_stat(&child_path) {
            Ok(entry) => {
                if entry.kind == OpfsKind::Directory {
                    return Ok(rejected_promise(
                        interp,
                        "TypeMismatchError",
                        "the entry is a directory, not a file",
                    ));
                }
                let handle =
                    make_file_handle(interp, Rc::clone(&file_backend), child_path, child_name);
                Ok(resolved_promise(interp, handle))
            }
            Err(failure) if failure.name == "NotFoundError" && create => {
                match file_backend.opfs_write_file(&child_path, Vec::new()) {
                    Ok(()) => {
                        let handle = make_file_handle(
                            interp,
                            Rc::clone(&file_backend),
                            child_path,
                            child_name,
                        );
                        Ok(resolved_promise(interp, handle))
                    }
                    Err(failure) => Ok(fight_promise_failure(interp, failure)),
                }
            }
            Err(failure) => Ok(fight_promise_failure(interp, failure)),
        }
    });
    obj.set("getFileHandle", get_file);

    let remove_backend = Rc::clone(&backend);
    let remove_path = path.clone();
    let remove_entry = interp.make_native("removeEntry", 2, move |interp, _this, args, _new| {
        let child_name = arg_string(interp, &args, 0)?;
        valid_handle_name(interp, &child_name)?;
        let options = args.get(1).cloned().unwrap_or(JsValue::Undefined);
        let recursive = truthy_option(interp, &options, "recursive")?;
        let child_path = join_path(&remove_path, &child_name);
        match remove_backend.opfs_stat(&child_path) {
            Ok(entry) => {
                let result = if entry.kind == OpfsKind::Directory {
                    if recursive {
                        remove_backend.opfs_remove_dir(&child_path)
                    } else {
                        // Engine removes a directory tree even
                        // without recursive; refuse non-empty
                        // ones per spec unless recursive is set.
                        match remove_backend.opfs_list_dir(&child_path) {
                            Ok(entries) if entries.is_empty() => {
                                remove_backend.opfs_remove_dir(&child_path)
                            }
                            Ok(_) => Err(StorageFailure::new(
                                "InvalidModificationError",
                                "directory is not empty and recursive is false",
                            )),
                            Err(failure) => Err(failure),
                        }
                    }
                } else {
                    remove_backend.opfs_remove_file(&child_path)
                };
                match result {
                    Ok(()) => Ok(resolved_promise(interp, JsValue::Undefined)),
                    Err(failure) => Ok(fight_promise_failure(interp, failure)),
                }
            }
            Err(failure) => Ok(fight_promise_failure(interp, failure)),
        }
    });
    obj.set("removeEntry", remove_entry);
    JsValue::Object(obj)
}

fn install_navigator_storage(interp: &mut Interpreter, backend: Rc<dyn StorageBackend>) {
    let navigator = interp.global_value("navigator");
    let Some(navigator_obj) = navigator.as_ref().and_then(JsValue::as_object).cloned() else {
        return;
    };
    let storage = JsObject::new("StorageManager");

    let dir_backend = Rc::clone(&backend);
    let get_directory = interp.make_native("getDirectory", 0, move |interp, _this, _args, _new| {
        let handle = make_directory_handle(
            interp,
            Rc::clone(&dir_backend),
            String::new(),
            String::new(),
        );
        Ok(resolved_promise(interp, handle))
    });
    storage.set("getDirectory", get_directory);

    let estimate_backend = Rc::clone(&backend);
    let estimate =
        interp.make_native(
            "estimate",
            0,
            move |interp, _this, _args, _new| match estimate_backend.estimate() {
                Ok((usage, quota)) => {
                    let object = JsObject::new("Object");
                    object.set("usage", JsValue::Number(usage as f64));
                    object.set("quota", JsValue::Number(quota as f64));
                    Ok(resolved_promise(interp, JsValue::Object(object)))
                }
                Err(failure) => Ok(fight_promise_failure(interp, failure)),
            },
        );
    storage.set("estimate", estimate);

    let persist_backend = Rc::clone(&backend);
    let persist =
        interp.make_native(
            "persist",
            0,
            move |interp, _this, _args, _new| match persist_backend.persist() {
                Ok(granted) => Ok(resolved_promise(interp, JsValue::Bool(granted))),
                Err(failure) => Ok(fight_promise_failure(interp, failure)),
            },
        );
    storage.set("persist", persist);

    let persisted_backend = Rc::clone(&backend);
    let persisted =
        interp.make_native(
            "persisted",
            0,
            move |interp, _this, _args, _new| match persisted_backend.persisted() {
                Ok(value) => Ok(resolved_promise(interp, JsValue::Bool(value))),
                Err(failure) => Ok(fight_promise_failure(interp, failure)),
            },
        );
    storage.set("persisted", persisted);

    navigator_obj.set("storage", JsValue::Object(storage));
}

/// Install the page storage globals: `localStorage`,
/// `sessionStorage`, `indexedDB`, and `navigator.storage`.
pub(crate) fn install(interp: &mut Interpreter, backend: Rc<dyn StorageBackend>) {
    let local = web_storage_object(interp, Rc::clone(&backend), StorageArea::Local);
    let session = web_storage_object(interp, Rc::clone(&backend), StorageArea::Session);
    interp.define_global("localStorage", local);
    interp.define_global("sessionStorage", session);
    install_indexed_db(interp, Rc::clone(&backend));
    install_navigator_storage(interp, backend);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::Vortex;

    #[derive(Default)]
    struct FakeStorage {
        local: RefCell<HashMap<String, String>>,
        session: RefCell<HashMap<String, String>>,
        ops: RefCell<Vec<String>>,
        files: RefCell<HashMap<String, Vec<u8>>>,
    }

    impl FakeStorage {
        fn area(&self, area: StorageArea) -> &RefCell<HashMap<String, String>> {
            match area {
                StorageArea::Local => &self.local,
                StorageArea::Session => &self.session,
            }
        }
    }

    impl StorageBackend for FakeStorage {
        fn web_get(&self, area: StorageArea, key: &str) -> Result<Option<String>, StorageFailure> {
            Ok(self.area(area).borrow().get(key).cloned())
        }
        fn web_set(&self, area: StorageArea, key: &str, value: &str) -> Result<(), StorageFailure> {
            self.area(area)
                .borrow_mut()
                .insert(key.to_string(), value.to_string());
            Ok(())
        }
        fn web_remove(&self, area: StorageArea, key: &str) -> Result<(), StorageFailure> {
            self.area(area).borrow_mut().remove(key);
            Ok(())
        }
        fn web_clear(&self, area: StorageArea) -> Result<(), StorageFailure> {
            self.area(area).borrow_mut().clear();
            Ok(())
        }
        fn web_keys(&self, area: StorageArea) -> Result<Vec<String>, StorageFailure> {
            Ok(self.area(area).borrow().keys().cloned().collect())
        }
        fn idb_open(&self, _name: &str, version: Option<u64>) -> Result<OpenInfo, StorageFailure> {
            let version = version.unwrap_or(1);
            Ok(OpenInfo {
                old_version: None,
                version,
            })
        }
        fn idb_delete_database(&self, _name: &str) -> Result<(), StorageFailure> {
            Ok(())
        }
        fn idb_list_databases(&self) -> Result<Vec<String>, StorageFailure> {
            Ok(vec!["db".to_string()])
        }
        fn idb_create_store(
            &self,
            _database: &str,
            _store: &str,
            _options: StoreOptions,
        ) -> Result<(), StorageFailure> {
            Ok(())
        }
        fn idb_delete_store(&self, _database: &str, _store: &str) -> Result<(), StorageFailure> {
            Ok(())
        }
        fn idb_list_stores(&self, _database: &str) -> Result<Vec<String>, StorageFailure> {
            Ok(Vec::new())
        }
        fn idb_create_index(
            &self,
            _database: &str,
            _store: &str,
            _index: &str,
            _options: IndexOptions,
        ) -> Result<(), StorageFailure> {
            Ok(())
        }
        fn idb_delete_index(
            &self,
            _database: &str,
            _store: &str,
            _index: &str,
        ) -> Result<(), StorageFailure> {
            Ok(())
        }
        fn idb_list_indexes(
            &self,
            _database: &str,
            _store: &str,
        ) -> Result<Vec<String>, StorageFailure> {
            Ok(Vec::new())
        }
        fn idb_transaction(
            &self,
            _database: &str,
            ops: Vec<TxOp>,
        ) -> Result<Vec<TxResult>, StorageFailure> {
            let mut results = Vec::new();
            for op in ops {
                self.ops.borrow_mut().push(format!("{op:?}"));
                results.push(match op {
                    TxOp::Put { key, .. } | TxOp::Add { key, .. } => {
                        TxResult::Key(key.unwrap_or(KeyValue::Number(1.0)))
                    }
                    TxOp::Get { .. } => TxResult::Value(Some(b"\"stored\"".to_vec())),
                    TxOp::GetAll { .. } => {
                        TxResult::Entries(vec![(KeyValue::Number(1.0), b"1".to_vec())])
                    }
                    TxOp::GetAllKeys { .. } => TxResult::Keys(vec![KeyValue::Number(1.0)]),
                    TxOp::Count { .. } => TxResult::Count(1),
                    TxOp::OpenCursor { .. } => TxResult::Cursor(Vec::new()),
                    TxOp::IndexGet { .. } => TxResult::Value(Some(b"2".to_vec())),
                    TxOp::IndexGetAll { .. } => TxResult::IndexRecords(Vec::new()),
                    TxOp::IndexGetAllKeys { .. } => TxResult::Keys(Vec::new()),
                    TxOp::IndexCount { .. } => TxResult::Count(0),
                    TxOp::Delete { .. } | TxOp::Clear { .. } => TxResult::Done,
                });
            }
            Ok(results)
        }
        fn idb_open_cursor(
            &self,
            _database: &str,
            _store: &str,
            _index: Option<&str>,
            _range: Option<&KeyRange>,
            _direction: CursorDirection,
            _key_only: bool,
        ) -> Result<CursorInfo, StorageFailure> {
            Ok(CursorInfo {
                id: 0,
                key: None,
                primary_key: None,
                value: None,
            })
        }
        fn idb_cursor_continue(
            &self,
            _cursor_id: u64,
            _count: u32,
        ) -> Result<CursorInfo, StorageFailure> {
            Ok(CursorInfo {
                id: 0,
                key: None,
                primary_key: None,
                value: None,
            })
        }
        fn idb_delete_record(
            &self,
            _database: &str,
            _store: &str,
            _key: KeyValue,
        ) -> Result<(), StorageFailure> {
            Ok(())
        }
        fn idb_cursor_close(&self, _cursor_id: u64) -> Result<bool, StorageFailure> {
            Ok(false)
        }
        fn opfs_create_dir(&self, path: &str) -> Result<(), StorageFailure> {
            if self.files.borrow().contains_key(path) {
                return Err(StorageFailure::new("ConstraintError", "already exists"));
            }
            Ok(())
        }
        fn opfs_create_dir_all(&self, _path: &str) -> Result<(), StorageFailure> {
            Ok(())
        }
        fn opfs_write_file(&self, path: &str, contents: Vec<u8>) -> Result<(), StorageFailure> {
            self.files.borrow_mut().insert(path.to_string(), contents);
            Ok(())
        }
        fn opfs_read_file(&self, path: &str) -> Result<Vec<u8>, StorageFailure> {
            self.files
                .borrow()
                .get(path)
                .cloned()
                .ok_or_else(|| StorageFailure::new("NotFoundError", "missing file"))
        }
        fn opfs_remove_file(&self, path: &str) -> Result<(), StorageFailure> {
            self.files.borrow_mut().remove(path);
            Ok(())
        }
        fn opfs_remove_dir(&self, _path: &str) -> Result<(), StorageFailure> {
            Ok(())
        }
        fn opfs_list_dir(&self, _path: &str) -> Result<Vec<OpfsEntryInfo>, StorageFailure> {
            Ok(Vec::new())
        }
        fn opfs_stat(&self, path: &str) -> Result<OpfsEntryInfo, StorageFailure> {
            if let Some(size) = self.files.borrow().get(path).map(Vec::len) {
                return Ok(OpfsEntryInfo {
                    name: path.rsplit('/').next().unwrap_or(path).to_string(),
                    kind: OpfsKind::File,
                    size: size as u64,
                });
            }
            Err(StorageFailure::new("NotFoundError", "missing entry"))
        }
        fn estimate(&self) -> Result<(u64, u64), StorageFailure> {
            Ok((10, 100))
        }
        fn persist(&self) -> Result<bool, StorageFailure> {
            Ok(true)
        }
        fn persisted(&self) -> Result<bool, StorageFailure> {
            Ok(true)
        }
    }

    fn attached() -> (Vortex, Rc<FakeStorage>) {
        let fake = Rc::new(FakeStorage::default());
        let mut vortex = Vortex::new();
        vortex.init().unwrap();
        vortex.attach_page_storage(fake.clone());
        (vortex, fake)
    }

    fn eval_string(vortex: &mut Vortex, script: &str) -> String {
        match vortex.execute(script) {
            Ok(JsValue::String(text)) => text,
            Ok(other) => panic!("expected string, got {other:?}"),
            Err(err) => panic!("{script:?} failed: {err:?}"),
        }
    }

    #[test]
    fn failure_builder_carries_dom_name() {
        let failure = StorageFailure::new("QuotaExceededError", "full");
        assert_eq!(failure.name, "QuotaExceededError");
        assert_eq!(failure.message, "full");
    }

    #[test]
    fn web_storage_methods_and_named_properties() {
        let (mut vortex, fake) = attached();
        let out = eval_string(
            &mut vortex,
            "localStorage.setItem('a', '1'); \
             localStorage.b = '2'; \
             sessionStorage.setItem('a', 's'); \
             const read = localStorage.getItem('a') + ':' + localStorage.b + ':' + localStorage.length; \
             localStorage.removeItem('a'); \
             delete localStorage.b; \
             read + ':' + localStorage.length + ':' + sessionStorage.getItem('a')",
        );
        assert_eq!(out, "1:2:2:0:s");
        assert!(fake.local.borrow().is_empty());
        let missing = vortex.execute("localStorage.getItem('nope')").unwrap();
        assert_eq!(missing, JsValue::Null);
    }

    #[test]
    fn indexed_db_open_upgrade_transaction_and_cursor_surface() {
        let (mut vortex, fake) = attached();
        let out = eval_string(
            &mut vortex,
            "globalThis.trace = ''; \
             const req = indexedDB.open('db', 1); \
             req.onupgradeneeded = () => { \
                 req.result.createObjectStore('s', { keyPath: 'id' }); \
                 trace += 'upgrade;'; \
             }; \
             req.onsuccess = () => { \
                 trace += 'open:' + req.result.version + ';'; \
                 const tx = req.result.transaction('s', 'readwrite'); \
                 tx.oncomplete = () => { trace += 'complete;'; }; \
                 const store = tx.objectStore('s'); \
                 const put = store.put({ id: 'k', v: 7 }); \
                 put.onsuccess = () => { trace += 'put:' + put.result + ';'; }; \
                 const get = store.get('k'); \
                 get.onsuccess = () => { trace += 'get:' + get.result + ';'; }; \
             }; \
             'scheduled'",
        );
        assert_eq!(out, "scheduled");
        // Microtasks have drained by the end of execute().
        assert_eq!(
            eval_string(&mut vortex, "trace"),
            "upgrade;open:1;put:1;get:stored;complete;"
        );
        assert!(
            fake.ops.borrow().iter().any(|op| op.contains("Put")),
            "transaction ops reached the backend: {:?}",
            fake.ops.borrow()
        );
    }

    #[test]
    fn opfs_handles_writable_and_storage_manager_promises() {
        let (mut vortex, fake) = attached();
        vortex
            .execute(
                "globalThis.out = ''; \
                 (async () => { \
                     const root = await navigator.storage.getDirectory(); \
                     const file = await root.getFileHandle('note.txt', { create: true }); \
                     const writable = await file.createWritable(); \
                     writable.write('hello'); \
                     const closed = writable.close(); \
                     await closed; \
                     const opened = await file.getFile(); \
                     const text = await opened.text(); \
                     const est = await navigator.storage.estimate(); \
                     const persisted = await navigator.storage.persist(); \
                     out = text + ':' + est.usage + '/' + est.quota + ':' + persisted; \
                 })();",
            )
            .expect("opfs script runs");
        vortex.pump().unwrap();
        assert_eq!(eval_string(&mut vortex, "out"), "hello:10/100:true");
        assert_eq!(
            fake.files.borrow().get("note.txt").cloned(),
            Some(b"hello".to_vec())
        );
    }
}
