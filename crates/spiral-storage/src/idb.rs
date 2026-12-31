//! IndexedDB subset: databases, object stores, and records,
//! keyed by storage key inside the engine's unified quota pool.
//!
//! This is the IndexedDB storage model beneath the JavaScript
//! object surface in `spiral-vortex::builtins::storage` (M3-10):
//!
//! - Keys are out-of-line by default; stores created with an
//!   inline `keyPath` extract their key from the JSON record
//!   value at that path (and auto-increment stores inject a
//!   generated key into the JSON object). Out-of-line stores
//!   still accept opaque bytes.
//! - Key ordering follows IndexedDB: numbers before strings
//!   before arrays, strings compared by UTF-16 code unit (as
//!   JavaScript strings compare), arrays lexicographically.
//! - Secondary indexes (unique and `multiEntry`) read index keys
//!   from JSON record values; unique constraints are enforced on
//!   every write path. Cursors iterate stores or indexes in any
//!   direction and can delete the current record.
//! - Single operations are auto-commit units. `idb_put_many` and
//!   `idb_transaction` add atomic all-or-nothing batches; a
//!   transaction applies every request against a cloned database
//!   before capacity is checked, so a failure leaves nothing
//!   changed.
//! - Record bytes count against the same per-partition quota as
//!   Local Storage and OPFS (the Storage Standard pool), and
//!   databases inherit their partition's durability/eviction
//!   treatment.

use std::cmp::Ordering;
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use spiral_context::StorageKey;

use crate::config::SessionId;
use crate::engine::StorageEngine;
use crate::error::{Result, StorageError};

/// An IndexedDB key: a number, a string, or an array of keys.
///
/// Ordering is the IndexedDB key order (numbers, then strings,
/// then arrays), not `f64`'s native partial order: `-0.0` and
/// `0.0` are the same key, and non-finite numbers are rejected at
/// write time (see `is_valid`), so the ordering is total over
/// every key that can be stored.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum IdbKey {
    /// A finite number.
    Number(f64),
    /// A string.
    Text(String),
    /// An array of keys.
    Array(Vec<IdbKey>),
}

impl IdbKey {
    /// Whether this is a valid IndexedDB key: every number finite.
    /// NaN and both infinities are invalid keys in the spec, as is
    /// any array containing an invalid element.
    #[must_use]
    pub fn is_valid(&self) -> bool {
        match self {
            Self::Number(value) => value.is_finite(),
            Self::Text(_) => true,
            Self::Array(items) => items.iter().all(Self::is_valid),
        }
    }

    /// The accounted size of this key in bytes, for quota.
    #[must_use]
    pub fn size(&self) -> u64 {
        match self {
            Self::Number(_) => 8,
            Self::Text(text) => text.len() as u64,
            Self::Array(items) => items.iter().map(Self::size).sum(),
        }
    }

    fn type_rank(&self) -> u8 {
        match self {
            Self::Number(_) => 0,
            Self::Text(_) => 1,
            Self::Array(_) => 2,
        }
    }

    fn compare(&self, other: &Self) -> Ordering {
        let rank = self.type_rank().cmp(&other.type_rank());
        if rank != Ordering::Equal {
            return rank;
        }
        match (self, other) {
            (Self::Number(a), Self::Number(b)) => {
                a.partial_cmp(b).unwrap_or_else(|| a.total_cmp(b))
            }
            (Self::Text(a), Self::Text(b)) => a.encode_utf16().cmp(b.encode_utf16()),
            (Self::Array(a), Self::Array(b)) => {
                for (left, right) in a.iter().zip(b.iter()) {
                    let ord = left.compare(right);
                    if ord != Ordering::Equal {
                        return ord;
                    }
                }
                a.len().cmp(&b.len())
            }
            _ => Ordering::Equal,
        }
    }
}

impl PartialEq for IdbKey {
    fn eq(&self, other: &Self) -> bool {
        self.compare(other) == Ordering::Equal
    }
}

impl Eq for IdbKey {}

impl PartialOrd for IdbKey {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for IdbKey {
    fn cmp(&self, other: &Self) -> Ordering {
        self.compare(other)
    }
}

/// A key range for range reads, mirroring `IDBKeyRange`: optional
/// lower/upper bounds, each open or closed. An absent bound is
/// unbounded on that side.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct IdbKeyRange {
    /// Lower bound, inclusive unless `lower_open`.
    pub lower: Option<IdbKey>,
    /// Upper bound, inclusive unless `upper_open`.
    pub upper: Option<IdbKey>,
    /// Whether `lower` excludes the bound key itself.
    pub lower_open: bool,
    /// Whether `upper` excludes the bound key itself.
    pub upper_open: bool,
}

impl IdbKeyRange {
    /// A range matching every key.
    #[must_use]
    pub fn unbounded() -> Self {
        Self::default()
    }

    /// The closed range holding exactly one key.
    #[must_use]
    pub fn only(key: IdbKey) -> Self {
        Self {
            lower: Some(key.clone()),
            upper: Some(key),
            lower_open: false,
            upper_open: false,
        }
    }

    /// A bounded range; pass `None` for an unbounded side.
    #[must_use]
    pub fn bound(
        lower: Option<IdbKey>,
        upper: Option<IdbKey>,
        lower_open: bool,
        upper_open: bool,
    ) -> Self {
        Self {
            lower,
            upper,
            lower_open,
            upper_open,
        }
    }

    /// Whether `key` falls inside this range.
    #[must_use]
    pub fn contains(&self, key: &IdbKey) -> bool {
        if let Some(lower) = &self.lower {
            let ord = key.cmp(lower);
            if ord == Ordering::Less || (self.lower_open && ord == Ordering::Equal) {
                return false;
            }
        }
        if let Some(upper) = &self.upper {
            let ord = key.cmp(upper);
            if ord == Ordering::Greater || (self.upper_open && ord == Ordering::Equal) {
                return false;
            }
        }
        true
    }
}

/// Creation options for an object store.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct IdbStoreOptions {
    /// Whether puts without a key generate the next numeric key
    /// for the store (starting at 1, skipping keys in use, and
    /// capped at the IndexedDB key-generator maximum).
    pub auto_increment: bool,
    /// Optional inline key path (dot-separated, e.g. `"id"` or
    /// `"meta.id"`). When set, record keys are extracted from the
    /// JSON-encoded record value at this path instead of being
    /// supplied out of line. Records in inline-keyed stores are
    /// JSON object text; out-of-line stores accept opaque bytes.
    pub key_path: Option<String>,
}

/// Creation options for a secondary index on an object store.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct IdbIndexOptions {
    /// Dot-separated key path within each record's JSON value.
    pub key_path: String,
    /// Whether two records may not share an index key.
    pub unique: bool,
    /// Whether each element of an array-valued key path becomes
    /// its own index entry (IndexedDB `multiEntry`).
    pub multi_entry: bool,
}

/// One record returned by an index query: the index key, the
/// primary key of the record, and the record value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdbIndexRecord {
    /// The extracted index key.
    pub key: IdbKey,
    /// The primary key of the underlying object store record.
    pub primary_key: IdbKey,
    /// The record's stored bytes.
    pub value: Vec<u8>,
}

/// Direction of a cursor iteration, mirroring `IDBCursorDirection`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum IdbCursorDirection {
    /// Forward in key order.
    #[default]
    Next,
    /// Forward in key order, skipping duplicate keys.
    NextUnique,
    /// Backward in key order.
    Prev,
    /// Backward in key order, skipping duplicate keys.
    PrevUnique,
}

/// One cursor position. `key` is the primary key for a store
/// cursor or the index key for an index cursor; `primary_key`
/// is always the store record's primary key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdbCursorEntry {
    /// Cursor key (index key for index cursors, else primary key).
    pub key: IdbKey,
    /// Primary key of the record.
    pub primary_key: IdbKey,
    /// Stored record bytes, or `None` for a key-only cursor.
    pub value: Option<Vec<u8>>,
}

/// A live cursor position returned by [`StorageEngine::idb_open_cursor`]
/// and [`StorageEngine::idb_cursor_continue`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdbCursor {
    /// Cursor handle (`0` once exhausted).
    pub id: u64,
    /// Current key, or `None` when exhausted.
    pub key: Option<IdbKey>,
    /// Current primary key, or `None` when exhausted.
    pub primary_key: Option<IdbKey>,
    /// Current record value, or `None` when exhausted or key-only.
    pub value: Option<Vec<u8>>,
}

/// One request inside an atomic multi-request IndexedDB transaction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum IdbTxOp {
    /// Insert or replace a record; `key: None` uses inline or
    /// auto-increment key resolution.
    Put {
        /// Object store name.
        store: String,
        /// Explicit key (rejected for inline-key stores).
        key: Option<IdbKey>,
        /// Record value bytes (JSON object for inline/indexed stores).
        value: Vec<u8>,
    },
    /// Insert a new record, failing with `Constraint` if its key
    /// already exists.
    Add {
        /// Object store name.
        store: String,
        /// Explicit key.
        key: Option<IdbKey>,
        /// Record value bytes.
        value: Vec<u8>,
    },
    /// Read one record.
    Get {
        /// Object store name.
        store: String,
        /// Primary key.
        key: IdbKey,
    },
    /// Read records in a key range.
    GetAll {
        /// Object store name.
        store: String,
        /// Optional key range (`None` is unbounded).
        range: Option<IdbKeyRange>,
    },
    /// Read primary keys in a key range.
    GetAllKeys {
        /// Object store name.
        store: String,
        /// Optional key range.
        range: Option<IdbKeyRange>,
    },
    /// Count records in a key range.
    Count {
        /// Object store name.
        store: String,
        /// Optional key range.
        range: Option<IdbKeyRange>,
    },
    /// Delete one record.
    Delete {
        /// Object store name.
        store: String,
        /// Primary key.
        key: IdbKey,
    },
    /// Delete every record in a store.
    Clear {
        /// Object store name.
        store: String,
    },
    /// Read a cursor snapshot over a store or index.
    OpenCursor {
        /// Object store name.
        store: String,
        /// Optional index name (cursor key is the index key).
        index: Option<String>,
        /// Optional key range.
        range: Option<IdbKeyRange>,
        /// Iteration direction.
        direction: IdbCursorDirection,
        /// Whether record values are omitted (key cursor).
        key_only: bool,
    },
    /// Read one record through an index.
    IndexGet {
        /// Object store name.
        store: String,
        /// Index name.
        index: String,
        /// Index key.
        key: IdbKey,
    },
    /// Read all index entries in a range.
    IndexGetAll {
        /// Object store name.
        store: String,
        /// Index name.
        index: String,
        /// Optional index-key range.
        range: Option<IdbKeyRange>,
    },
    /// Read all primary keys through an index in a range.
    IndexGetAllKeys {
        /// Object store name.
        store: String,
        /// Index name.
        index: String,
        /// Optional index-key range.
        range: Option<IdbKeyRange>,
    },
    /// Count index entries in a range.
    IndexCount {
        /// Object store name.
        store: String,
        /// Index name.
        index: String,
        /// Optional index-key range.
        range: Option<IdbKeyRange>,
    },
}

/// One staged schema change inside a version upgrade.
/// [`StorageEngine::idb_upgrade`] applies the whole list against a
/// cloned database and commits only when every change succeeds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum IdbSchemaOp {
    /// Create an object store.
    CreateStore {
        /// Store name.
        store: String,
        /// Store options.
        options: IdbStoreOptions,
    },
    /// Delete an object store.
    DeleteStore {
        /// Store name.
        store: String,
    },
    /// Create a secondary index.
    CreateIndex {
        /// Object store name.
        store: String,
        /// Index name.
        index: String,
        /// Index options.
        options: IdbIndexOptions,
    },
    /// Delete a secondary index.
    DeleteIndex {
        /// Object store name.
        store: String,
        /// Index name.
        index: String,
    },
}

/// The result of one [`IdbTxOp`], in request order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum IdbTxResult {
    /// Key stored by a put/add.
    Key(IdbKey),
    /// Record read by get.
    Value(Option<Vec<u8>>),
    /// Records returned by getAll.
    Entries(Vec<(IdbKey, Vec<u8>)>),
    /// Keys returned by getAllKeys.
    Keys(Vec<IdbKey>),
    /// Count returned by count.
    Count(usize),
    /// Cursor snapshot returned by openCursor (empty when none).
    Cursor(Vec<IdbCursorEntry>),
    /// Index records returned by IndexGetAll.
    IndexRecords(Vec<IdbIndexRecord>),
    /// Successful mutation with no value (delete/clear).
    Done,
}

/// Largest key the auto-increment generator may produce: the
/// IndexedDB key-generator maximum, 2^53. Per IndexedDB 3.0
/// §2.11 the generator fails only when its current number is
/// greater than 2^53, so 2^53 is the highest key it can
/// generate (and the counter may then sit at 2^53 + 1). Every
/// integer up to this value is exact in `f64`, so generated keys
/// never collide through float rounding; anything beyond it is
/// reported as generator exhaustion rather than generated.
const MAX_AUTO_INCREMENT_KEY: u64 = 1 << 53;

fn json_value_to_key(value: &serde_json::Value) -> Result<Option<IdbKey>> {
    match value {
        serde_json::Value::Null => Ok(None),
        serde_json::Value::Bool(_) => Err(StorageError::Data(
            "boolean is not a valid IndexedDB key".to_string(),
        )),
        serde_json::Value::Number(number) => {
            let value = number.as_f64().ok_or_else(|| {
                StorageError::Data("IndexedDB numeric key is not representable".to_string())
            })?;
            if !value.is_finite() {
                return Err(StorageError::Data(
                    "IndexedDB numeric key is not finite".to_string(),
                ));
            }
            Ok(Some(IdbKey::Number(value)))
        }
        serde_json::Value::String(text) => Ok(Some(IdbKey::Text(text.clone()))),
        serde_json::Value::Array(items) => {
            let mut keys = Vec::with_capacity(items.len());
            for item in items {
                let key = json_value_to_key(item)?.ok_or_else(|| {
                    StorageError::Data("null inside an IndexedDB array key is invalid".to_string())
                })?;
                keys.push(key);
            }
            Ok(Some(IdbKey::Array(keys)))
        }
        serde_json::Value::Object(_) => Err(StorageError::Data(
            "object is not a valid IndexedDB key".to_string(),
        )),
    }
}

fn idb_key_to_json(key: &IdbKey) -> serde_json::Value {
    match key {
        IdbKey::Number(number) => serde_json::Number::from_f64(*number)
            .map_or(serde_json::Value::Null, serde_json::Value::Number),
        IdbKey::Text(text) => serde_json::Value::String(text.clone()),
        IdbKey::Array(items) => {
            serde_json::Value::Array(items.iter().map(idb_key_to_json).collect())
        }
    }
}

fn json_at_path<'a>(root: &'a serde_json::Value, path: &str) -> Option<&'a serde_json::Value> {
    let mut current = root;
    for segment in path.split('.') {
        if segment.is_empty() {
            return None;
        }
        current = current.as_object()?.get(segment)?;
    }
    Some(current)
}

/// Extract the inline or index key stored in JSON record bytes at
/// `key_path`. Returns `Ok(None)` when the path is absent or null.
fn structured_key_from_json(bytes: &[u8], key_path: &str) -> Result<Option<IdbKey>> {
    let parsed: serde_json::Value = serde_json::from_slice(bytes).map_err(|err| {
        StorageError::Data(format!("record value is not JSON for key path: {err}"))
    })?;
    let Some(value) = json_at_path(&parsed, key_path) else {
        return Ok(None);
    };
    if value.is_null() {
        return Ok(None);
    }
    json_value_to_key(value)
}

fn extract_index_keys(value: &[u8], options: &IdbIndexOptions) -> Result<Vec<IdbKey>> {
    let parsed: serde_json::Value = serde_json::from_slice(value).map_err(|err| {
        StorageError::Data(format!(
            "record value is not JSON for index key path: {err}"
        ))
    })?;
    let Some(found) = json_at_path(&parsed, &options.key_path) else {
        return Ok(Vec::new());
    };
    if found.is_null() {
        return Ok(Vec::new());
    }
    if options.multi_entry {
        if let serde_json::Value::Array(items) = found {
            let mut keys = Vec::with_capacity(items.len());
            for item in items {
                if let Some(key) = json_value_to_key(item)? {
                    keys.push(key);
                }
            }
            return Ok(keys);
        }
    }
    Ok(json_value_to_key(found)?.into_iter().collect())
}

fn inject_inline_key(bytes: &[u8], key_path: &str, key: &IdbKey) -> Result<Vec<u8>> {
    fn insert_json_path(
        current: &mut serde_json::Value,
        segments: &[&str],
        key: &IdbKey,
        key_path: &str,
    ) -> Result<()> {
        let serde_json::Value::Object(map) = current else {
            return Err(StorageError::Data(format!(
                "record value is not a JSON object at key path \"{key_path}\""
            )));
        };
        let Some((first, rest)) = segments.split_first() else {
            return Err(StorageError::Data(format!(
                "invalid inline key path \"{key_path}\""
            )));
        };
        if rest.is_empty() {
            map.insert((*first).to_string(), idb_key_to_json(key));
            return Ok(());
        }
        let child = map
            .entry((*first).to_string())
            .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
        insert_json_path(child, rest, key, key_path)
    }

    let mut parsed: serde_json::Value = serde_json::from_slice(bytes).map_err(|err| {
        StorageError::Data(format!("record value is not JSON for inline key: {err}"))
    })?;
    let segments: Vec<&str> = key_path.split('.').collect();
    if segments.is_empty() || segments.iter().any(|segment| segment.is_empty()) {
        return Err(StorageError::Data(format!(
            "invalid inline key path \"{key_path}\""
        )));
    }
    insert_json_path(&mut parsed, &segments, key, key_path)?;
    serde_json::to_vec(&parsed)
        .map_err(|err| StorageError::Data(format!("inline key injection failed: {err}")))
}

fn resolve_write_key(
    key_path: &Option<String>,
    auto_increment: bool,
    next_auto: u64,
    explicit: Option<IdbKey>,
    value: &[u8],
    contains: impl Fn(&IdbKey) -> bool,
) -> Result<(IdbKey, Vec<u8>)> {
    if let Some(path) = key_path {
        if explicit.is_some() {
            return Err(StorageError::Data(
                "an inline-key object store does not accept an explicit key".to_string(),
            ));
        }
        match structured_key_from_json(value, path)? {
            Some(key) => {
                if !key.is_valid() {
                    return Err(StorageError::Data(
                        "inline key is not a valid IndexedDB key".to_string(),
                    ));
                }
                Ok((key, value.to_vec()))
            }
            None => {
                if !auto_increment {
                    return Err(StorageError::Data(format!(
                        "record has no key at inline key path \"{path}\""
                    )));
                }
                let key = ObjectStore::auto_key_from(next_auto, contains)?;
                let injected = inject_inline_key(value, path, &key)?;
                Ok((key, injected))
            }
        }
    } else {
        match explicit {
            Some(key) => {
                if !key.is_valid() {
                    return Err(StorageError::Data(
                        "record key is not a valid IndexedDB key".to_string(),
                    ));
                }
                Ok((key, value.to_vec()))
            }
            None => {
                if !auto_increment {
                    return Err(StorageError::Data(
                        "object store requires an explicit key".to_string(),
                    ));
                }
                let key = ObjectStore::auto_key_from(next_auto, contains)?;
                Ok((key, value.to_vec()))
            }
        }
    }
}

fn order_cursor_entries(
    mut entries: Vec<IdbCursorEntry>,
    direction: IdbCursorDirection,
) -> Vec<IdbCursorEntry> {
    entries.sort_by(|left, right| {
        left.key
            .cmp(&right.key)
            .then_with(|| left.primary_key.cmp(&right.primary_key))
    });
    match direction {
        IdbCursorDirection::Next => entries,
        IdbCursorDirection::NextUnique => {
            let mut out: Vec<IdbCursorEntry> = Vec::new();
            for entry in entries {
                if out.last().is_none_or(|last| last.key != entry.key) {
                    out.push(entry);
                }
            }
            out
        }
        IdbCursorDirection::Prev => {
            entries.reverse();
            entries
        }
        IdbCursorDirection::PrevUnique => {
            entries.reverse();
            let mut out: Vec<IdbCursorEntry> = Vec::new();
            for entry in entries {
                if out.last().is_none_or(|last| last.key != entry.key) {
                    out.push(entry);
                }
            }
            out
        }
    }
}

/// One object store: keyed byte records with optional inline
/// key path and secondary indexes.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct ObjectStore {
    pub(crate) auto_increment: bool,
    pub(crate) next_auto_key: u64,
    pub(crate) key_path: Option<String>,
    pub(crate) indexes: BTreeMap<String, IdbIndexOptions>,
    pub(crate) records: BTreeMap<IdbKey, Vec<u8>>,
}

impl ObjectStore {
    pub(crate) fn new(options: IdbStoreOptions) -> Self {
        Self {
            auto_increment: options.auto_increment,
            next_auto_key: 1,
            key_path: options.key_path,
            indexes: BTreeMap::new(),
            records: BTreeMap::new(),
        }
    }

    /// Accounted bytes: every record's key size plus value length,
    /// plus inline key path and index definition text.
    pub(crate) fn usage(&self) -> u64 {
        let definitions = self.key_path.as_ref().map_or(0, String::len) as u64
            + self
                .indexes
                .iter()
                .map(|(name, options)| {
                    (name.len() as u64).saturating_add(options.key_path.len() as u64)
                })
                .fold(0u64, u64::saturating_add);
        let records = self
            .records
            .iter()
            .map(|(key, value)| key.size().saturating_add(value.len() as u64))
            .fold(0u64, u64::saturating_add);
        definitions.saturating_add(records)
    }

    /// Whether every stored key is valid (snapshot validation:
    /// keys are validated on write, so a snapshot carrying an
    /// invalid key was not produced by this engine).
    pub(crate) fn keys_valid(&self) -> bool {
        self.records.keys().all(IdbKey::is_valid)
            && self.indexes.iter().all(|(name, options)| {
                !name.is_empty()
                    && !options.key_path.is_empty()
                    && options
                        .key_path
                        .split('.')
                        .all(|segment| !segment.is_empty())
            })
            && self.key_path.as_ref().is_none_or(|path| {
                !path.is_empty() && path.split('.').all(|segment| !segment.is_empty())
            })
    }

    fn check_index_constraints(&self, primary_key: &IdbKey, value: &[u8]) -> Result<()> {
        for (name, options) in &self.indexes {
            if !options.unique {
                continue;
            }
            let new_keys = extract_index_keys(value, options)?;
            if new_keys.is_empty() {
                continue;
            }
            for (other_primary, other_value) in &self.records {
                if other_primary == primary_key {
                    continue;
                }
                let existing = extract_index_keys(other_value, options)?;
                for key in &new_keys {
                    if existing.contains(key) {
                        return Err(StorageError::Constraint(format!(
                            "unique index \"{name}\" already contains key {key:?}"
                        )));
                    }
                }
            }
        }
        Ok(())
    }

    fn store_cursor_entries(
        &self,
        range: Option<&IdbKeyRange>,
        key_only: bool,
    ) -> Vec<IdbCursorEntry> {
        self.records
            .iter()
            .filter(|(key, _)| range.is_none_or(|range| range.contains(key)))
            .map(|(key, value)| IdbCursorEntry {
                key: key.clone(),
                primary_key: key.clone(),
                value: if key_only { None } else { Some(value.clone()) },
            })
            .collect()
    }

    fn index_cursor_entries(
        &self,
        index_name: &str,
        range: Option<&IdbKeyRange>,
        key_only: bool,
    ) -> Result<Vec<IdbCursorEntry>> {
        let options = self.indexes.get(index_name).ok_or_else(|| {
            StorageError::NotFound(format!("index \"{index_name}\" does not exist"))
        })?;
        let mut entries = Vec::new();
        for (primary_key, value) in &self.records {
            for key in extract_index_keys(value, options)? {
                if range.is_none_or(|range| range.contains(&key)) {
                    entries.push(IdbCursorEntry {
                        key,
                        primary_key: primary_key.clone(),
                        value: if key_only { None } else { Some(value.clone()) },
                    });
                }
            }
        }
        Ok(entries)
    }

    fn cursor_entries(
        &self,
        index: Option<&str>,
        range: Option<&IdbKeyRange>,
        direction: IdbCursorDirection,
        key_only: bool,
    ) -> Result<Vec<IdbCursorEntry>> {
        let entries = match index {
            Some(index_name) => self.index_cursor_entries(index_name, range, key_only)?,
            None => self.store_cursor_entries(range, key_only),
        };
        Ok(order_cursor_entries(entries, direction))
    }

    /// The first unused generated key at or after `start`, or a
    /// [`StorageError::Constraint`] error once the generator has
    /// passed [`MAX_AUTO_INCREMENT_KEY`]. The bound is checked
    /// before every candidate is formed, so a counter that an
    /// explicit key at or beyond 2^64 pushed past the maximum —
    /// where the `f64`-to-`u64` conversion saturates and float
    /// spacing swallows successive integers — terminates with an
    /// error instead of looping on a candidate that can never
    /// advance.
    fn auto_key_from(start: u64, contains: impl Fn(&IdbKey) -> bool) -> Result<IdbKey> {
        let mut candidate = start.max(1);
        loop {
            if candidate > MAX_AUTO_INCREMENT_KEY {
                return Err(StorageError::Constraint(
                    "auto-increment key generator exhausted".to_string(),
                ));
            }
            let key = IdbKey::Number(candidate as f64);
            if !contains(&key) {
                return Ok(key);
            }
            candidate += 1;
        }
    }

    /// The counter value after `key` has been stored, following
    /// IndexedDB 3.0 §2.11 ("possibly update the key
    /// generator"): `value = min(key, 2^53)`, floored; if
    /// `value` is at or beyond the counter the counter becomes
    /// `value + 1`. Keys beyond 2^53 therefore park the counter
    /// at the exhausted sentinel 2^53 + 1 that `auto_key_from`
    /// rejects. Negative keys floor below every counter (which
    /// starts at 1), so they never advance it.
    fn counter_after_key(current: u64, key: &IdbKey) -> u64 {
        let IdbKey::Number(generated) = key else {
            return current;
        };
        if !generated.is_finite() {
            return current;
        }
        let floored = generated.min(MAX_AUTO_INCREMENT_KEY as f64).floor();
        if floored < 0.0 {
            return current;
        }
        let value = floored as u64;
        if value >= current {
            value + 1
        } else {
            current
        }
    }

    /// Advance the generator past a key just stored, when this
    /// store auto-increments.
    pub(crate) fn note_key_used(&mut self, key: &IdbKey) {
        if self.auto_increment {
            self.next_auto_key = Self::counter_after_key(self.next_auto_key, key);
        }
    }
}

/// One IndexedDB database: a version plus its object stores.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct IdbDb {
    pub(crate) version: u64,
    pub(crate) stores: BTreeMap<String, ObjectStore>,
}

impl IdbDb {
    pub(crate) fn new(version: u64) -> Self {
        Self {
            version,
            stores: BTreeMap::new(),
        }
    }

    /// Accounted bytes: store names plus every store's records.
    pub(crate) fn usage(&self) -> u64 {
        self.stores
            .iter()
            .map(|(name, store)| (name.len() as u64).saturating_add(store.usage()))
            .fold(0u64, u64::saturating_add)
    }

    pub(crate) fn keys_valid(&self) -> bool {
        self.stores.values().all(ObjectStore::keys_valid)
    }
}

impl StorageEngine {
    /// Open the named database at `version`, creating it if
    /// absent. Opening at a lower version than the stored one is
    /// a [`StorageError::Version`] error; opening at a higher
    /// version records the upgrade (stores are preserved — the
    /// caller then creates/deletes stores, modelling the upgrade
    /// transaction's schema step). Version 0 is rejected.
    ///
    /// Returns the database's version after the call.
    pub fn idb_open(
        &mut self,
        session: Option<SessionId>,
        key: &StorageKey,
        name: &str,
        version: u64,
    ) -> Result<u64> {
        let pool_key = self.pool_key(session, key)?;
        if version == 0 {
            return Err(StorageError::Version(
                "database version must be at least 1".to_string(),
            ));
        }
        let existing = self
            .partition_of(&pool_key)
            .and_then(|partition| partition.idbs.get(name))
            .map(|db| db.version);
        match existing {
            Some(current) if current > version => Err(StorageError::Version(format!(
                "database \"{name}\" is at version {current}, cannot open at {version}"
            ))),
            Some(current) => {
                self.touch(&pool_key);
                if current < version {
                    if let Some(db) = self
                        .partition_of_mut(&pool_key)
                        .and_then(|partition| partition.idbs.get_mut(name))
                    {
                        db.version = version;
                    }
                }
                Ok(version.max(current))
            }
            None => {
                self.ensure_capacity(&pool_key, name.len() as i128)?;
                let partition = self.get_or_create_partition(&pool_key);
                partition.idbs.insert(name.to_string(), IdbDb::new(version));
                self.touch(&pool_key);
                Ok(version)
            }
        }
    }

    /// Open or upgrade a database atomically: the version bump
    /// and every staged [`IdbSchemaOp`] apply to a clone of the
    /// database, commit only when all succeed, and leave the
    /// stored version and schema untouched on failure. Returns
    /// `(old_version, new_version)` where `old_version` is `None`
    /// for a newly created database.
    pub fn idb_upgrade(
        &mut self,
        session: Option<SessionId>,
        key: &StorageKey,
        name: &str,
        version: u64,
        changes: &[IdbSchemaOp],
    ) -> Result<(Option<u64>, u64)> {
        if version == 0 {
            return Err(StorageError::Version(
                "database version must be at least 1".to_string(),
            ));
        }
        let pool_key = self.pool_key(session, key)?;
        let old_partition = self.partition_of(&pool_key).cloned();
        let old_version = old_partition
            .as_ref()
            .and_then(|partition| partition.idbs.get(name))
            .map(|db| db.version);
        if let Some(current) = old_version {
            if current > version {
                return Err(StorageError::Version(format!(
                    "database \"{name}\" is at version {current}, cannot open at {version}"
                )));
            }
        }
        let mut db = old_partition
            .as_ref()
            .and_then(|partition| partition.idbs.get(name))
            .cloned()
            .unwrap_or_else(|| IdbDb::new(version));
        db.version = version;
        for change in changes {
            apply_schema_op(&mut db, change)?;
        }
        let old_usage = old_partition
            .as_ref()
            .map_or(0, crate::engine::Partition::usage);
        let mut new_partition = old_partition.clone().unwrap_or_default();
        new_partition.idbs.insert(name.to_string(), db.clone());
        let delta = new_partition.usage() as i128 - old_usage as i128;
        self.ensure_capacity(&pool_key, delta)?;
        let partition = self.get_or_create_partition(&pool_key);
        partition.idbs.insert(name.to_string(), db);
        self.touch(&pool_key);
        Ok((old_version, version))
    }

    /// Create an object store in an existing database.
    pub fn idb_create_store(
        &mut self,
        session: Option<SessionId>,
        key: &StorageKey,
        database: &str,
        store: &str,
        options: IdbStoreOptions,
    ) -> Result<()> {
        let pool_key = self.pool_key(session, key)?;
        match self
            .partition_of(&pool_key)
            .and_then(|partition| partition.idbs.get(database))
        {
            None => {
                return Err(StorageError::NotFound(format!(
                    "database \"{database}\" does not exist"
                )));
            }
            Some(db) if db.stores.contains_key(store) => {
                return Err(StorageError::Constraint(format!(
                    "object store \"{store}\" already exists in \"{database}\""
                )));
            }
            Some(_) => {}
        }
        if let Some(path) = &options.key_path {
            if path.is_empty() || path.split('.').any(|segment| segment.is_empty()) {
                return Err(StorageError::Data(format!(
                    "invalid inline key path \"{path}\""
                )));
            }
        }
        let definition_bytes =
            store.len() as u64 + options.key_path.as_ref().map_or(0, String::len) as u64;
        self.ensure_capacity(&pool_key, definition_bytes as i128)?;
        let partition = self.get_or_create_partition(&pool_key);
        if let Some(db) = partition.idbs.get_mut(database) {
            db.stores
                .insert(store.to_string(), ObjectStore::new(options));
        }
        self.touch(&pool_key);
        Ok(())
    }

    /// Delete an object store from a database.
    pub fn idb_delete_store(
        &mut self,
        session: Option<SessionId>,
        key: &StorageKey,
        database: &str,
        store: &str,
    ) -> Result<()> {
        let pool_key = self.pool_key(session, key)?;
        let removed = self
            .partition_of_mut(&pool_key)
            .and_then(|partition| partition.idbs.get_mut(database))
            .and_then(|db| db.stores.remove(store));
        match removed {
            Some(_) => {
                self.touch(&pool_key);
                Ok(())
            }
            None => Err(StorageError::NotFound(format!(
                "object store \"{store}\" does not exist in \"{database}\""
            ))),
        }
    }

    /// Delete a whole database. Deleting an absent database
    /// succeeds (the desired end state already holds).
    pub fn idb_delete_database(
        &mut self,
        session: Option<SessionId>,
        key: &StorageKey,
        database: &str,
    ) -> Result<()> {
        let pool_key = self.pool_key(session, key)?;
        if let Some(partition) = self.partition_of_mut(&pool_key) {
            partition.idbs.remove(database);
        }
        self.touch(&pool_key);
        Ok(())
    }

    /// Names of every database in the partition, sorted.
    pub fn idb_list_databases(
        &mut self,
        session: Option<SessionId>,
        key: &StorageKey,
    ) -> Result<Vec<String>> {
        let pool_key = self.pool_key(session, key)?;
        let names = match self.partition_of(&pool_key) {
            Some(partition) => partition.idbs.keys().cloned().collect(),
            None => Vec::new(),
        };
        self.touch(&pool_key);
        Ok(names)
    }

    /// Names of every object store in a database, sorted.
    pub fn idb_list_stores(
        &mut self,
        session: Option<SessionId>,
        key: &StorageKey,
        database: &str,
    ) -> Result<Vec<String>> {
        let pool_key = self.pool_key(session, key)?;
        let db = self
            .partition_of(&pool_key)
            .and_then(|partition| partition.idbs.get(database))
            .ok_or_else(|| {
                StorageError::NotFound(format!("database \"{database}\" does not exist"))
            })?;
        let names = db.stores.keys().cloned().collect();
        self.touch(&pool_key);
        Ok(names)
    }

    /// Insert or replace one record. Inline-key stores derive the
    /// key from the JSON record value at the store's `key_path`
    /// (and reject explicit keys); other stores use `record_key`
    /// or the auto-increment generator. Errors with
    /// [`StorageError::Data`] when no key can be resolved, or
    /// [`StorageError::Constraint`] when the generator is
    /// exhausted or a unique index would collide. Returns the key
    /// the record was stored under.
    pub fn idb_put(
        &mut self,
        session: Option<SessionId>,
        key: &StorageKey,
        database: &str,
        store: &str,
        record_key: Option<IdbKey>,
        value: Vec<u8>,
    ) -> Result<IdbKey> {
        let pool_key = self.pool_key(session, key)?;
        let (resolved, value, delta) = {
            let object_store = self.idb_store(&pool_key, database, store)?;
            let (resolved, value) = resolve_write_key(
                &object_store.key_path,
                object_store.auto_increment,
                object_store.next_auto_key,
                record_key,
                &value,
                |candidate| object_store.records.contains_key(candidate),
            )?;
            object_store.check_index_constraints(&resolved, &value)?;
            let delta = match object_store.records.get(&resolved) {
                Some(old_value) => value.len() as i128 - old_value.len() as i128,
                None => resolved.size() as i128 + value.len() as i128,
            };
            (resolved, value, delta)
        };
        self.ensure_capacity(&pool_key, delta)?;
        let partition = self.get_or_create_partition(&pool_key);
        let object_store = partition
            .idbs
            .get_mut(database)
            .and_then(|db| db.stores.get_mut(store))
            .expect("store existence checked above");
        object_store.note_key_used(&resolved);
        object_store.records.insert(resolved.clone(), value);
        self.touch(&pool_key);
        Ok(resolved)
    }

    /// Atomically insert or replace a batch of records: every key
    /// is validated, unique indexes are checked against both
    /// existing records and earlier writes in the batch, and the
    /// quota delta is computed before anything is written, so a
    /// failing batch changes nothing. Returns the keys the records
    /// were stored under, in batch order.
    pub fn idb_put_many(
        &mut self,
        session: Option<SessionId>,
        key: &StorageKey,
        database: &str,
        store: &str,
        records: Vec<(Option<IdbKey>, Vec<u8>)>,
    ) -> Result<Vec<IdbKey>> {
        let pool_key = self.pool_key(session, key)?;
        // Simulate against a cloned store so duplicate keys inside
        // the batch, inline key injection, indexes, and the
        // auto-increment generator behave exactly as the real
        // writes will.
        let (simulated, resolved_keys, delta) = {
            let object_store = self.idb_store(&pool_key, database, store)?;
            let mut simulated = object_store.clone();
            let mut resolved_keys = Vec::with_capacity(records.len());
            for (record_key, value) in &records {
                let (resolved, resolved_value) = resolve_write_key(
                    &simulated.key_path,
                    simulated.auto_increment,
                    simulated.next_auto_key,
                    record_key.clone(),
                    value,
                    |candidate| simulated.records.contains_key(candidate),
                )?;
                simulated.check_index_constraints(&resolved, &resolved_value)?;
                simulated.note_key_used(&resolved);
                simulated.records.insert(resolved.clone(), resolved_value);
                resolved_keys.push(resolved);
            }
            let delta = simulated.usage() as i128 - object_store.usage() as i128;
            (simulated, resolved_keys, delta)
        };
        self.ensure_capacity(&pool_key, delta)?;
        let partition = self.get_or_create_partition(&pool_key);
        let object_store = partition
            .idbs
            .get_mut(database)
            .and_then(|db| db.stores.get_mut(store))
            .expect("store existence checked above");
        *object_store = simulated;
        self.touch(&pool_key);
        Ok(resolved_keys)
    }

    /// Read one record. Absent key → `Ok(None)`; absent database
    /// or store → [`StorageError::NotFound`].
    pub fn idb_get(
        &mut self,
        session: Option<SessionId>,
        key: &StorageKey,
        database: &str,
        store: &str,
        record_key: &IdbKey,
    ) -> Result<Option<Vec<u8>>> {
        let pool_key = self.pool_key(session, key)?;
        let value = self
            .idb_store(&pool_key, database, store)?
            .records
            .get(record_key)
            .cloned();
        self.touch(&pool_key);
        Ok(value)
    }

    /// Read every record whose key falls in `range` (`None` means
    /// unbounded), in IndexedDB key order.
    pub fn idb_get_all(
        &mut self,
        session: Option<SessionId>,
        key: &StorageKey,
        database: &str,
        store: &str,
        range: Option<&IdbKeyRange>,
    ) -> Result<Vec<(IdbKey, Vec<u8>)>> {
        let pool_key = self.pool_key(session, key)?;
        let all: Vec<(IdbKey, Vec<u8>)> = self
            .idb_store(&pool_key, database, store)?
            .records
            .iter()
            .filter(|(k, _)| range.is_none_or(|range| range.contains(k)))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        self.touch(&pool_key);
        Ok(all)
    }

    /// Delete one record. Returns whether it existed.
    pub fn idb_delete(
        &mut self,
        session: Option<SessionId>,
        key: &StorageKey,
        database: &str,
        store: &str,
        record_key: &IdbKey,
    ) -> Result<bool> {
        let pool_key = self.pool_key(session, key)?;
        // Existence first so a missing store still errors.
        let _ = self.idb_store(&pool_key, database, store)?;
        let removed = self
            .partition_of_mut(&pool_key)
            .and_then(|partition| partition.idbs.get_mut(database))
            .and_then(|db| db.stores.get_mut(store))
            .and_then(|object_store| object_store.records.remove(record_key));
        self.touch(&pool_key);
        Ok(removed.is_some())
    }

    /// Delete every record in a store.
    pub fn idb_clear(
        &mut self,
        session: Option<SessionId>,
        key: &StorageKey,
        database: &str,
        store: &str,
    ) -> Result<()> {
        let pool_key = self.pool_key(session, key)?;
        let _ = self.idb_store(&pool_key, database, store)?;
        if let Some(object_store) = self
            .partition_of_mut(&pool_key)
            .and_then(|partition| partition.idbs.get_mut(database))
            .and_then(|db| db.stores.get_mut(store))
        {
            object_store.records.clear();
        }
        self.touch(&pool_key);
        Ok(())
    }

    /// The number of records in a store.
    pub fn idb_count(
        &mut self,
        session: Option<SessionId>,
        key: &StorageKey,
        database: &str,
        store: &str,
    ) -> Result<usize> {
        let pool_key = self.pool_key(session, key)?;
        let count = self.idb_store(&pool_key, database, store)?.records.len();
        self.touch(&pool_key);
        Ok(count)
    }

    /// The stored version of `name`, or `None` when the database
    /// does not exist.
    pub fn idb_database_version(
        &mut self,
        session: Option<SessionId>,
        key: &StorageKey,
        name: &str,
    ) -> Result<Option<u64>> {
        let pool_key = self.pool_key(session, key)?;
        let version = self
            .partition_of(&pool_key)
            .and_then(|partition| partition.idbs.get(name))
            .map(|db| db.version);
        self.touch(&pool_key);
        Ok(version)
    }

    /// Create a secondary index on an existing object store.
    pub fn idb_create_index(
        &mut self,
        session: Option<SessionId>,
        key: &StorageKey,
        database: &str,
        store: &str,
        index: &str,
        options: IdbIndexOptions,
    ) -> Result<()> {
        let pool_key = self.pool_key(session, key)?;
        if index.is_empty() {
            return Err(StorageError::Data(
                "index name must not be empty".to_string(),
            ));
        }
        if options.key_path.is_empty()
            || options
                .key_path
                .split('.')
                .any(|segment| segment.is_empty())
        {
            return Err(StorageError::Data(format!(
                "invalid index key path \"{}\"",
                options.key_path
            )));
        }
        let object_store = self.idb_store(&pool_key, database, store)?;
        if object_store.indexes.contains_key(index) {
            return Err(StorageError::Constraint(format!(
                "index \"{index}\" already exists on \"{store}\""
            )));
        }
        if options.unique {
            let mut seen: Vec<IdbKey> = Vec::new();
            for value in object_store.records.values() {
                for index_key in extract_index_keys(value, &options)? {
                    if seen.contains(&index_key) {
                        return Err(StorageError::Constraint(format!(
                            "unique index \"{index}\" would duplicate key {index_key:?}"
                        )));
                    }
                    seen.push(index_key);
                }
            }
        }
        let definition_bytes = (index.len() + options.key_path.len()) as i128;
        self.ensure_capacity(&pool_key, definition_bytes)?;
        let object_store = self
            .partition_of_mut(&pool_key)
            .and_then(|partition| partition.idbs.get_mut(database))
            .and_then(|db| db.stores.get_mut(store))
            .expect("store existence checked above");
        object_store.indexes.insert(index.to_string(), options);
        self.touch(&pool_key);
        Ok(())
    }

    /// Delete a secondary index from an object store.
    pub fn idb_delete_index(
        &mut self,
        session: Option<SessionId>,
        key: &StorageKey,
        database: &str,
        store: &str,
        index: &str,
    ) -> Result<()> {
        let pool_key = self.pool_key(session, key)?;
        let _ = self.idb_store(&pool_key, database, store)?;
        let removed = self
            .partition_of_mut(&pool_key)
            .and_then(|partition| partition.idbs.get_mut(database))
            .and_then(|db| db.stores.get_mut(store))
            .and_then(|object_store| object_store.indexes.remove(index));
        match removed {
            Some(_) => {
                self.touch(&pool_key);
                Ok(())
            }
            None => Err(StorageError::NotFound(format!(
                "index \"{index}\" does not exist on \"{store}\""
            ))),
        }
    }

    /// Names of every index on an object store, sorted.
    pub fn idb_list_indexes(
        &mut self,
        session: Option<SessionId>,
        key: &StorageKey,
        database: &str,
        store: &str,
    ) -> Result<Vec<String>> {
        let pool_key = self.pool_key(session, key)?;
        let names = self
            .idb_store(&pool_key, database, store)?
            .indexes
            .keys()
            .cloned()
            .collect();
        self.touch(&pool_key);
        Ok(names)
    }

    /// Read the first record matching `index_key` through an index
    /// (lowest primary key wins when the index is not unique).
    pub fn idb_get_from_index(
        &mut self,
        session: Option<SessionId>,
        key: &StorageKey,
        database: &str,
        store: &str,
        index: &str,
        index_key: &IdbKey,
    ) -> Result<Option<Vec<u8>>> {
        if !index_key.is_valid() {
            return Err(StorageError::Data(
                "index key is not a valid IndexedDB key".to_string(),
            ));
        }
        let pool_key = self.pool_key(session, key)?;
        let range = IdbKeyRange::only(index_key.clone());
        let entry = self
            .idb_store(&pool_key, database, store)?
            .index_cursor_entries(index, Some(&range), false)?
            .into_iter()
            .min_by(|left, right| left.primary_key.cmp(&right.primary_key));
        self.touch(&pool_key);
        Ok(entry.and_then(|entry| entry.value))
    }

    /// Read the primary key matching `index_key` through an index.
    pub fn idb_get_key_from_index(
        &mut self,
        session: Option<SessionId>,
        key: &StorageKey,
        database: &str,
        store: &str,
        index: &str,
        index_key: &IdbKey,
    ) -> Result<Option<IdbKey>> {
        if !index_key.is_valid() {
            return Err(StorageError::Data(
                "index key is not a valid IndexedDB key".to_string(),
            ));
        }
        let pool_key = self.pool_key(session, key)?;
        let range = IdbKeyRange::only(index_key.clone());
        let entry = self
            .idb_store(&pool_key, database, store)?
            .index_cursor_entries(index, Some(&range), true)?
            .into_iter()
            .min_by(|left, right| left.primary_key.cmp(&right.primary_key));
        self.touch(&pool_key);
        Ok(entry.map(|entry| entry.primary_key))
    }

    /// Read every index entry in `range`, ordered by index key then
    /// primary key.
    pub fn idb_get_all_from_index(
        &mut self,
        session: Option<SessionId>,
        key: &StorageKey,
        database: &str,
        store: &str,
        index: &str,
        range: Option<&IdbKeyRange>,
    ) -> Result<Vec<IdbIndexRecord>> {
        let pool_key = self.pool_key(session, key)?;
        let mut entries = self
            .idb_store(&pool_key, database, store)?
            .index_cursor_entries(index, range, false)?;
        entries = order_cursor_entries(entries, IdbCursorDirection::Next);
        let records = entries
            .into_iter()
            .map(|entry| IdbIndexRecord {
                key: entry.key,
                primary_key: entry.primary_key,
                value: entry.value.unwrap_or_default(),
            })
            .collect();
        self.touch(&pool_key);
        Ok(records)
    }

    /// Count index entries whose index key falls in `range`.
    pub fn idb_count_from_index(
        &mut self,
        session: Option<SessionId>,
        key: &StorageKey,
        database: &str,
        store: &str,
        index: &str,
        range: Option<&IdbKeyRange>,
    ) -> Result<usize> {
        let pool_key = self.pool_key(session, key)?;
        let count = self
            .idb_store(&pool_key, database, store)?
            .index_cursor_entries(index, range, true)?
            .len();
        self.touch(&pool_key);
        Ok(count)
    }

    /// Apply a multi-request transaction atomically: every
    /// operation runs against a cloned database, so any failure
    /// (invalid key, constraint, missing store, quota) leaves the
    /// database exactly as it was before the transaction.
    pub fn idb_transaction(
        &mut self,
        session: Option<SessionId>,
        key: &StorageKey,
        database: &str,
        ops: Vec<IdbTxOp>,
    ) -> Result<Vec<IdbTxResult>> {
        let pool_key = self.pool_key(session, key)?;
        let old_partition = self.partition_of(&pool_key).cloned().ok_or_else(|| {
            StorageError::NotFound(format!("database \"{database}\" does not exist"))
        })?;
        let mut db = old_partition.idbs.get(database).cloned().ok_or_else(|| {
            StorageError::NotFound(format!("database \"{database}\" does not exist"))
        })?;
        let mut results = Vec::with_capacity(ops.len());
        for op in ops {
            results.push(apply_tx_op(&mut db, op)?);
        }
        let mut new_partition = old_partition.clone();
        new_partition.idbs.insert(database.to_string(), db.clone());
        let delta = new_partition.usage() as i128 - old_partition.usage() as i128;
        self.ensure_capacity(&pool_key, delta)?;
        let partition = self.get_or_create_partition(&pool_key);
        partition.idbs.insert(database.to_string(), db);
        self.touch(&pool_key);
        Ok(results)
    }

    /// Open a cursor over a store or index. Returns the first
    /// position; an exhausted cursor has `id == 0` and `key == None`.
    #[allow(clippy::too_many_arguments)]
    pub fn idb_open_cursor(
        &mut self,
        session: Option<SessionId>,
        key: &StorageKey,
        database: &str,
        store: &str,
        index: Option<&str>,
        range: Option<&IdbKeyRange>,
        direction: IdbCursorDirection,
        key_only: bool,
    ) -> Result<IdbCursor> {
        let pool_key = self.pool_key(session, key)?;
        let entries = self
            .idb_store(&pool_key, database, store)?
            .cursor_entries(index, range, direction, key_only)?;
        let cursor = if entries.is_empty() {
            IdbCursor {
                id: 0,
                key: None,
                primary_key: None,
                value: None,
            }
        } else {
            let id = self.next_cursor_id.max(1);
            self.next_cursor_id = id.wrapping_add(1).max(1);
            let first = entries[0].clone();
            self.cursor_states.insert(
                id,
                crate::engine::CursorState {
                    pool_key: pool_key.clone(),
                    database: database.to_string(),
                    store: store.to_string(),
                    entries,
                    position: 0,
                },
            );
            IdbCursor {
                id,
                key: Some(first.key),
                primary_key: Some(first.primary_key),
                value: first.value,
            }
        };
        self.touch(&pool_key);
        Ok(cursor)
    }

    /// Advance a cursor by `count` positions and return the new
    /// position. An exhausted cursor removes its handle and has
    /// `id == 0`, `key == None`. The handle is bound to the
    /// caller's partition: a handle opened under another storage
    /// key is refused as if it did not exist.
    pub fn idb_cursor_continue(
        &mut self,
        session: Option<SessionId>,
        key: &StorageKey,
        cursor_id: u64,
        count: u32,
    ) -> Result<IdbCursor> {
        let pool_key = self.pool_key(session, key)?;
        let (cursor, exhausted) = {
            let state = match self.cursor_states.get_mut(&cursor_id) {
                Some(state) if state.pool_key == pool_key => state,
                _ => {
                    return Err(StorageError::NotFound(
                        "cursor handle does not exist".to_string(),
                    ))
                }
            };
            let step = count.max(1) as usize;
            let next = state.position.saturating_add(step);
            if next >= state.entries.len() {
                (None, true)
            } else {
                state.position = next;
                let entry = state.entries[next].clone();
                (
                    Some(IdbCursor {
                        id: cursor_id,
                        key: Some(entry.key),
                        primary_key: Some(entry.primary_key),
                        value: entry.value,
                    }),
                    false,
                )
            }
        };
        if exhausted {
            self.cursor_states.remove(&cursor_id);
            self.touch(&pool_key);
            return Ok(IdbCursor {
                id: 0,
                key: None,
                primary_key: None,
                value: None,
            });
        }
        self.touch(&pool_key);
        Ok(cursor.expect("non-exhausted cursor has an entry"))
    }

    /// Delete the record at the cursor's current primary key. A
    /// handle owned by another partition is refused as if it did
    /// not exist, deleting nothing.
    pub fn idb_cursor_delete(
        &mut self,
        session: Option<SessionId>,
        key: &StorageKey,
        cursor_id: u64,
    ) -> Result<()> {
        let pool_key = self.pool_key(session, key)?;
        let (database, store, primary_key) = {
            let state = match self.cursor_states.get(&cursor_id) {
                Some(state) if state.pool_key == pool_key => state,
                _ => {
                    return Err(StorageError::NotFound(
                        "cursor handle does not exist".to_string(),
                    ))
                }
            };
            let entry = state
                .entries
                .get(state.position)
                .ok_or_else(|| StorageError::InvalidState("cursor is exhausted".to_string()))?;
            (
                state.database.clone(),
                state.store.clone(),
                entry.primary_key.clone(),
            )
        };
        let removed = self
            .partition_of_mut(&pool_key)
            .and_then(|partition| partition.idbs.get_mut(&database))
            .and_then(|db| db.stores.get_mut(&store))
            .and_then(|object_store| object_store.records.remove(&primary_key));
        if removed.is_none() {
            return Err(StorageError::NotFound(format!(
                "cursor record {primary_key:?} no longer exists"
            )));
        }
        self.touch(&pool_key);
        Ok(())
    }

    /// Close a cursor handle, returning whether it was open. A
    /// live handle owned by another partition is refused and
    /// left open.
    pub fn idb_cursor_close(
        &mut self,
        session: Option<SessionId>,
        key: &StorageKey,
        cursor_id: u64,
    ) -> Result<bool> {
        let pool_key = self.pool_key(session, key)?;
        match self.cursor_states.get(&cursor_id) {
            Some(state) if state.pool_key != pool_key => Err(StorageError::NotFound(
                "cursor handle does not exist".to_string(),
            )),
            Some(_) => Ok(self.cursor_states.remove(&cursor_id).is_some()),
            None => Ok(false),
        }
    }

    fn idb_store(
        &self,
        pool_key: &crate::engine::PoolKey,
        database: &str,
        store: &str,
    ) -> Result<&ObjectStore> {
        let db = self
            .partition_of(pool_key)
            .and_then(|partition| partition.idbs.get(database))
            .ok_or_else(|| {
                StorageError::NotFound(format!("database \"{database}\" does not exist"))
            })?;
        db.stores.get(store).ok_or_else(|| {
            StorageError::NotFound(format!(
                "object store \"{store}\" does not exist in \"{database}\""
            ))
        })
    }
}

fn apply_schema_op(db: &mut IdbDb, change: &IdbSchemaOp) -> Result<()> {
    match change {
        IdbSchemaOp::CreateStore { store, options } => {
            if db.stores.contains_key(store) {
                return Err(StorageError::Constraint(format!(
                    "object store \"{store}\" already exists"
                )));
            }
            if let Some(path) = &options.key_path {
                if path.is_empty() || path.split('.').any(|segment| segment.is_empty()) {
                    return Err(StorageError::Data(format!(
                        "invalid inline key path \"{path}\""
                    )));
                }
            }
            db.stores
                .insert(store.clone(), ObjectStore::new(options.clone()));
            Ok(())
        }
        IdbSchemaOp::DeleteStore { store } => {
            if db.stores.remove(store).is_none() {
                return Err(StorageError::NotFound(format!(
                    "object store \"{store}\" does not exist"
                )));
            }
            Ok(())
        }
        IdbSchemaOp::CreateIndex {
            store,
            index,
            options,
        } => {
            if index.is_empty() {
                return Err(StorageError::Data(
                    "index name must not be empty".to_string(),
                ));
            }
            if options.key_path.is_empty()
                || options
                    .key_path
                    .split('.')
                    .any(|segment| segment.is_empty())
            {
                return Err(StorageError::Data(format!(
                    "invalid index key path \"{}\"",
                    options.key_path
                )));
            }
            let object_store = db.stores.get(store).ok_or_else(|| {
                StorageError::NotFound(format!("object store \"{store}\" does not exist"))
            })?;
            if object_store.indexes.contains_key(index) {
                return Err(StorageError::Constraint(format!(
                    "index \"{index}\" already exists on \"{store}\""
                )));
            }
            if options.unique {
                let mut seen: Vec<IdbKey> = Vec::new();
                for value in object_store.records.values() {
                    for index_key in extract_index_keys(value, options)? {
                        if seen.contains(&index_key) {
                            return Err(StorageError::Constraint(format!(
                                "unique index \"{index}\" would duplicate key {index_key:?}"
                            )));
                        }
                        seen.push(index_key);
                    }
                }
            }
            let object_store = db.stores.get_mut(store).expect("checked above");
            object_store.indexes.insert(index.clone(), options.clone());
            Ok(())
        }
        IdbSchemaOp::DeleteIndex { store, index } => {
            let object_store = db.stores.get_mut(store).ok_or_else(|| {
                StorageError::NotFound(format!("object store \"{store}\" does not exist"))
            })?;
            if object_store.indexes.remove(index).is_none() {
                return Err(StorageError::NotFound(format!(
                    "index \"{index}\" does not exist on \"{store}\""
                )));
            }
            Ok(())
        }
    }
}

fn apply_tx_op(db: &mut IdbDb, op: IdbTxOp) -> Result<IdbTxResult> {
    let store_exists = |db: &IdbDb, store: &str| -> Result<()> {
        if db.stores.contains_key(store) {
            Ok(())
        } else {
            Err(StorageError::NotFound(format!(
                "object store \"{store}\" does not exist"
            )))
        }
    };
    match op {
        IdbTxOp::Put { store, key, value } => {
            store_exists(db, &store)?;
            let (resolved, resolved_value) = {
                let object_store = db.stores.get(&store).expect("checked above");
                let (resolved, resolved_value) = resolve_write_key(
                    &object_store.key_path,
                    object_store.auto_increment,
                    object_store.next_auto_key,
                    key,
                    &value,
                    |candidate| object_store.records.contains_key(candidate),
                )?;
                object_store.check_index_constraints(&resolved, &resolved_value)?;
                (resolved, resolved_value)
            };
            let object_store = db.stores.get_mut(&store).expect("checked above");
            object_store.note_key_used(&resolved);
            object_store
                .records
                .insert(resolved.clone(), resolved_value);
            Ok(IdbTxResult::Key(resolved))
        }
        IdbTxOp::Add { store, key, value } => {
            store_exists(db, &store)?;
            let (resolved, resolved_value) = {
                let object_store = db.stores.get(&store).expect("checked above");
                let (resolved, resolved_value) = resolve_write_key(
                    &object_store.key_path,
                    object_store.auto_increment,
                    object_store.next_auto_key,
                    key,
                    &value,
                    |candidate| object_store.records.contains_key(candidate),
                )?;
                object_store.check_index_constraints(&resolved, &resolved_value)?;
                (resolved, resolved_value)
            };
            if db
                .stores
                .get(&store)
                .expect("checked above")
                .records
                .contains_key(&resolved)
            {
                return Err(StorageError::Constraint(format!(
                    "record key {resolved:?} already exists in \"{store}\""
                )));
            }
            let object_store = db.stores.get_mut(&store).expect("checked above");
            object_store.note_key_used(&resolved);
            object_store
                .records
                .insert(resolved.clone(), resolved_value);
            Ok(IdbTxResult::Key(resolved))
        }
        IdbTxOp::Get { store, key } => {
            store_exists(db, &store)?;
            if !key.is_valid() {
                return Err(StorageError::Data(
                    "record key is not a valid IndexedDB key".to_string(),
                ));
            }
            let value = db
                .stores
                .get(&store)
                .expect("checked above")
                .records
                .get(&key)
                .cloned();
            Ok(IdbTxResult::Value(value))
        }
        IdbTxOp::GetAll { store, range } => {
            store_exists(db, &store)?;
            let entries = db
                .stores
                .get(&store)
                .expect("checked above")
                .records
                .iter()
                .filter(|(key, _)| range.as_ref().is_none_or(|range| range.contains(key)))
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect();
            Ok(IdbTxResult::Entries(entries))
        }
        IdbTxOp::GetAllKeys { store, range } => {
            store_exists(db, &store)?;
            let keys = db
                .stores
                .get(&store)
                .expect("checked above")
                .records
                .keys()
                .filter(|key| range.as_ref().is_none_or(|range| range.contains(key)))
                .cloned()
                .collect();
            Ok(IdbTxResult::Keys(keys))
        }
        IdbTxOp::Count { store, range } => {
            store_exists(db, &store)?;
            let count = db
                .stores
                .get(&store)
                .expect("checked above")
                .records
                .keys()
                .filter(|key| range.as_ref().is_none_or(|range| range.contains(key)))
                .count();
            Ok(IdbTxResult::Count(count))
        }
        IdbTxOp::Delete { store, key } => {
            store_exists(db, &store)?;
            if !key.is_valid() {
                return Err(StorageError::Data(
                    "record key is not a valid IndexedDB key".to_string(),
                ));
            }
            db.stores
                .get_mut(&store)
                .expect("checked above")
                .records
                .remove(&key);
            Ok(IdbTxResult::Done)
        }
        IdbTxOp::Clear { store } => {
            store_exists(db, &store)?;
            db.stores
                .get_mut(&store)
                .expect("checked above")
                .records
                .clear();
            Ok(IdbTxResult::Done)
        }
        IdbTxOp::OpenCursor {
            store,
            index,
            range,
            direction,
            key_only,
        } => {
            store_exists(db, &store)?;
            let entries = db
                .stores
                .get(&store)
                .expect("checked above")
                .cursor_entries(index.as_deref(), range.as_ref(), direction, key_only)?;
            Ok(IdbTxResult::Cursor(entries))
        }
        IdbTxOp::IndexGet { store, index, key } => {
            store_exists(db, &store)?;
            if !key.is_valid() {
                return Err(StorageError::Data(
                    "index key is not a valid IndexedDB key".to_string(),
                ));
            }
            let range = IdbKeyRange::only(key);
            let entry = db
                .stores
                .get(&store)
                .expect("checked above")
                .index_cursor_entries(&index, Some(&range), false)?
                .into_iter()
                .min_by(|left, right| left.primary_key.cmp(&right.primary_key));
            Ok(IdbTxResult::Value(entry.and_then(|entry| entry.value)))
        }
        IdbTxOp::IndexGetAll {
            store,
            index,
            range,
        } => {
            store_exists(db, &store)?;
            let entries = db
                .stores
                .get(&store)
                .expect("checked above")
                .index_cursor_entries(&index, range.as_ref(), false)?;
            let records = order_cursor_entries(entries, IdbCursorDirection::Next)
                .into_iter()
                .map(|entry| IdbIndexRecord {
                    key: entry.key,
                    primary_key: entry.primary_key,
                    value: entry.value.unwrap_or_default(),
                })
                .collect();
            Ok(IdbTxResult::IndexRecords(records))
        }
        IdbTxOp::IndexGetAllKeys {
            store,
            index,
            range,
        } => {
            store_exists(db, &store)?;
            let entries = db
                .stores
                .get(&store)
                .expect("checked above")
                .index_cursor_entries(&index, range.as_ref(), true)?;
            let keys = order_cursor_entries(entries, IdbCursorDirection::Next)
                .into_iter()
                .map(|entry| entry.primary_key)
                .collect();
            Ok(IdbTxResult::Keys(keys))
        }
        IdbTxOp::IndexCount {
            store,
            index,
            range,
        } => {
            store_exists(db, &store)?;
            let count = db
                .stores
                .get(&store)
                .expect("checked above")
                .index_cursor_entries(&index, range.as_ref(), true)?
                .len();
            Ok(IdbTxResult::Count(count))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ProfileMode;
    use crate::engine::test_support::{origin_key, Quota};

    fn engine() -> StorageEngine {
        StorageEngine::with_config(ProfileMode::Persistent, Quota::tiny().config())
            .expect("tiny config valid")
    }

    #[test]
    fn key_ordering_numbers_then_strings_then_arrays() {
        assert!(IdbKey::Number(2.0) < IdbKey::Number(10.0));
        assert!(IdbKey::Number(f64::MAX) < IdbKey::Text(String::new()));
        assert!(IdbKey::Text("z".into()) < IdbKey::Array(vec![]));
        assert!(IdbKey::Text("a".into()) < IdbKey::Text("b".into()));
        assert!(
            IdbKey::Array(vec![IdbKey::Number(1.0)])
                < IdbKey::Array(vec![IdbKey::Number(1.0), IdbKey::Number(2.0)])
        );
        assert_eq!(IdbKey::Number(-0.0), IdbKey::Number(0.0));
    }

    #[test]
    fn key_validity_rejects_non_finite_numbers_anywhere() {
        assert!(IdbKey::Number(1.5).is_valid());
        assert!(!IdbKey::Number(f64::NAN).is_valid());
        assert!(!IdbKey::Number(f64::INFINITY).is_valid());
        assert!(!IdbKey::Array(vec![
            IdbKey::Text("ok".into()),
            IdbKey::Number(f64::NEG_INFINITY)
        ])
        .is_valid());
        assert!(IdbKey::Array(vec![]).is_valid());
    }

    #[test]
    fn key_range_boundaries() {
        let range = IdbKeyRange::only(IdbKey::Text("k".into()));
        assert!(range.contains(&IdbKey::Text("k".into())));
        assert!(!range.contains(&IdbKey::Text("j".into())));

        let open = IdbKeyRange::bound(
            Some(IdbKey::Number(1.0)),
            Some(IdbKey::Number(3.0)),
            true,
            true,
        );
        assert!(!open.contains(&IdbKey::Number(1.0)));
        assert!(open.contains(&IdbKey::Number(2.0)));
        assert!(!open.contains(&IdbKey::Number(3.0)));

        assert!(IdbKeyRange::unbounded().contains(&IdbKey::Text("anything".into())));
    }

    #[test]
    fn open_create_put_get_round_trip_and_version_rules() {
        let mut engine = engine();
        let key = origin_key("https://example.com");
        assert_eq!(engine.idb_open(None, &key, "db", 1).unwrap(), 1);
        engine
            .idb_create_store(None, &key, "db", "s", IdbStoreOptions::default())
            .unwrap();
        engine
            .idb_put(
                None,
                &key,
                "db",
                "s",
                Some(IdbKey::Text("greeting".into())),
                b"hello".to_vec(),
            )
            .unwrap();
        assert_eq!(
            engine
                .idb_get(None, &key, "db", "s", &IdbKey::Text("greeting".into()))
                .unwrap(),
            Some(b"hello".to_vec())
        );
        assert_eq!(
            engine
                .idb_get(None, &key, "db", "s", &IdbKey::Text("absent".into()))
                .unwrap(),
            None
        );
        // Downgrade and version 0 are version errors; upgrade works.
        assert!(matches!(
            engine.idb_open(None, &key, "db", 0),
            Err(StorageError::Version(_))
        ));
        assert_eq!(engine.idb_open(None, &key, "db", 2).unwrap(), 2);
        assert!(matches!(
            engine.idb_open(None, &key, "db", 1),
            Err(StorageError::Version(_))
        ));
        // Records survive the recorded upgrade.
        assert_eq!(engine.idb_count(None, &key, "db", "s").unwrap(), 1);
    }

    #[test]
    fn store_creation_conflicts_and_missing_database_error() {
        let mut engine = engine();
        let key = origin_key("https://example.com");
        assert!(matches!(
            engine.idb_create_store(None, &key, "ghost", "s", IdbStoreOptions::default()),
            Err(StorageError::NotFound(_))
        ));
        engine.idb_open(None, &key, "db", 1).unwrap();
        engine
            .idb_create_store(None, &key, "db", "s", IdbStoreOptions::default())
            .unwrap();
        assert!(matches!(
            engine.idb_create_store(None, &key, "db", "s", IdbStoreOptions::default()),
            Err(StorageError::Constraint(_))
        ));
        assert_eq!(
            engine.idb_list_stores(None, &key, "db").unwrap(),
            vec!["s".to_string()]
        );
        assert_eq!(
            engine.idb_list_databases(None, &key).unwrap(),
            vec!["db".to_string()]
        );
    }

    #[test]
    fn auto_increment_skips_keys_in_use() {
        let mut engine = engine();
        let key = origin_key("https://example.com");
        engine.idb_open(None, &key, "db", 1).unwrap();
        engine
            .idb_create_store(
                None,
                &key,
                "db",
                "auto",
                IdbStoreOptions {
                    auto_increment: true,
                    key_path: None,
                },
            )
            .unwrap();
        assert_eq!(
            engine
                .idb_put(None, &key, "db", "auto", None, b"a".to_vec())
                .unwrap(),
            IdbKey::Number(1.0)
        );
        // Explicit key 2 in hand: the generator must skip to 3.
        engine
            .idb_put(
                None,
                &key,
                "db",
                "auto",
                Some(IdbKey::Number(2.0)),
                b"b".to_vec(),
            )
            .unwrap();
        assert_eq!(
            engine
                .idb_put(None, &key, "db", "auto", None, b"c".to_vec())
                .unwrap(),
            IdbKey::Number(3.0)
        );
    }

    #[test]
    fn auto_increment_after_huge_explicit_key_errors_instead_of_hanging() {
        let mut engine = engine();
        let key = origin_key("https://example.com");
        engine.idb_open(None, &key, "db", 1).unwrap();
        for store_name in ["auto", "auto_huge"] {
            engine
                .idb_create_store(
                    None,
                    &key,
                    "db",
                    store_name,
                    IdbStoreOptions {
                        auto_increment: true,
                        key_path: None,
                    },
                )
                .unwrap();
        }
        // 2^64 is finite, so a valid key, but its u64 conversion
        // saturates and float spacing there swallows successive
        // integers: the generator must report exhaustion rather
        // than spin on a candidate that never advances.
        let huge = IdbKey::Number(2f64.powi(64));
        engine
            .idb_put(None, &key, "db", "auto", Some(huge.clone()), b"a".to_vec())
            .unwrap();
        assert!(matches!(
            engine.idb_put(None, &key, "db", "auto", None, b"b".to_vec()),
            Err(StorageError::Constraint(_))
        ));
        assert_eq!(engine.idb_count(None, &key, "db", "auto").unwrap(), 1);
        assert_eq!(
            engine.idb_get(None, &key, "db", "auto", &huge).unwrap(),
            Some(b"a".to_vec())
        );
        // 1e300 (also a valid, finite key) reaches the same state.
        engine
            .idb_put(
                None,
                &key,
                "db",
                "auto_huge",
                Some(IdbKey::Number(1e300)),
                b"a".to_vec(),
            )
            .unwrap();
        assert!(matches!(
            engine.idb_put(None, &key, "db", "auto_huge", None, b"b".to_vec()),
            Err(StorageError::Constraint(_))
        ));
        assert_eq!(engine.idb_count(None, &key, "db", "auto_huge").unwrap(), 1);
    }

    #[test]
    fn auto_increment_after_huge_explicit_key_errors_instead_of_hanging_in_put_many() {
        let mut engine = engine();
        let key = origin_key("https://example.com");
        engine.idb_open(None, &key, "db", 1).unwrap();
        for store_name in ["auto", "auto_batch"] {
            engine
                .idb_create_store(
                    None,
                    &key,
                    "db",
                    store_name,
                    IdbStoreOptions {
                        auto_increment: true,
                        key_path: None,
                    },
                )
                .unwrap();
        }
        let huge = IdbKey::Number(2f64.powi(64));
        engine
            .idb_put(None, &key, "db", "auto", Some(huge.clone()), b"a".to_vec())
            .unwrap();
        assert!(matches!(
            engine.idb_put_many(None, &key, "db", "auto", vec![(None, b"b".to_vec())]),
            Err(StorageError::Constraint(_))
        ));
        assert_eq!(engine.idb_count(None, &key, "db", "auto").unwrap(), 1);
        // A huge explicit key followed by a keyless record inside
        // one batch exhausts the simulated generator too, and the
        // atomic batch writes nothing.
        let result = engine.idb_put_many(
            None,
            &key,
            "db",
            "auto_batch",
            vec![(Some(huge.clone()), b"a".to_vec()), (None, b"b".to_vec())],
        );
        assert!(matches!(result, Err(StorageError::Constraint(_))));
        assert_eq!(engine.idb_count(None, &key, "db", "auto_batch").unwrap(), 0);
    }

    #[test]
    fn auto_increment_generates_up_to_the_generator_maximum() {
        let mut engine = engine();
        let key = origin_key("https://example.com");
        engine.idb_open(None, &key, "db", 1).unwrap();
        engine
            .idb_create_store(
                None,
                &key,
                "db",
                "auto",
                IdbStoreOptions {
                    auto_increment: true,
                    key_path: None,
                },
            )
            .unwrap();
        engine
            .idb_put(
                None,
                &key,
                "db",
                "auto",
                Some(IdbKey::Number((MAX_AUTO_INCREMENT_KEY - 1) as f64)),
                b"a".to_vec(),
            )
            .unwrap();
        assert_eq!(
            engine
                .idb_put(None, &key, "db", "auto", None, b"b".to_vec())
                .unwrap(),
            IdbKey::Number(MAX_AUTO_INCREMENT_KEY as f64)
        );
        assert!(matches!(
            engine.idb_put(None, &key, "db", "auto", None, b"c".to_vec()),
            Err(StorageError::Constraint(_))
        ));
    }

    #[test]
    fn auto_increment_follows_spec_for_fractional_and_top_of_range_keys() {
        let mut engine = engine();
        let key = origin_key("https://example.com");
        engine.idb_open(None, &key, "db", 1).unwrap();
        for store_name in ["fractional", "top"] {
            engine
                .idb_create_store(
                    None,
                    &key,
                    "db",
                    store_name,
                    IdbStoreOptions {
                        auto_increment: true,
                        key_path: None,
                    },
                )
                .unwrap();
        }
        // IndexedDB 3.0 §2.11 floors the explicit key before
        // advancing: 2.5 parks the counter at 3, so the next
        // keyless put generates 3, not 1.
        engine
            .idb_put(
                None,
                &key,
                "db",
                "fractional",
                Some(IdbKey::Number(2.5)),
                b"a".to_vec(),
            )
            .unwrap();
        assert_eq!(
            engine
                .idb_put(None, &key, "db", "fractional", None, b"b".to_vec())
                .unwrap(),
            IdbKey::Number(3.0)
        );
        // The generator may still produce 2^53: storing
        // 2^53 - 1 explicitly advances the counter to 2^53.
        engine
            .idb_put(
                None,
                &key,
                "db",
                "top",
                Some(IdbKey::Number((MAX_AUTO_INCREMENT_KEY - 1) as f64)),
                b"a".to_vec(),
            )
            .unwrap();
        assert_eq!(
            engine
                .idb_put(None, &key, "db", "top", None, b"b".to_vec())
                .unwrap(),
            IdbKey::Number(MAX_AUTO_INCREMENT_KEY as f64)
        );
        assert!(matches!(
            engine.idb_put(None, &key, "db", "top", None, b"c".to_vec()),
            Err(StorageError::Constraint(_))
        ));
    }

    #[test]
    fn put_without_key_on_manual_store_is_a_data_error() {
        let mut engine = engine();
        let key = origin_key("https://example.com");
        engine.idb_open(None, &key, "db", 1).unwrap();
        engine
            .idb_create_store(None, &key, "db", "manual", IdbStoreOptions::default())
            .unwrap();
        assert!(matches!(
            engine.idb_put(None, &key, "db", "manual", None, b"x".to_vec()),
            Err(StorageError::Data(_))
        ));
        assert!(matches!(
            engine.idb_put(
                None,
                &key,
                "db",
                "manual",
                Some(IdbKey::Number(f64::NAN)),
                b"x".to_vec()
            ),
            Err(StorageError::Data(_))
        ));
        assert_eq!(engine.idb_count(None, &key, "db", "manual").unwrap(), 0);
    }

    #[test]
    fn put_many_is_atomic_on_invalid_key() {
        let mut engine = engine();
        let key = origin_key("https://example.com");
        engine.idb_open(None, &key, "db", 1).unwrap();
        engine
            .idb_create_store(None, &key, "db", "s", IdbStoreOptions::default())
            .unwrap();
        let result = engine.idb_put_many(
            None,
            &key,
            "db",
            "s",
            vec![
                (Some(IdbKey::Text("good".into())), b"1".to_vec()),
                (Some(IdbKey::Number(f64::INFINITY)), b"2".to_vec()),
            ],
        );
        assert!(matches!(result, Err(StorageError::Data(_))));
        assert_eq!(engine.idb_count(None, &key, "db", "s").unwrap(), 0);
    }

    #[test]
    fn same_size_overwrite_fits_a_full_partition() {
        // Accounting: store name "s" (1) + key "k" (1) + a
        // 10-byte value = 12, exactly the per-partition quota.
        // An overwrite with a same-size value grows usage by
        // nothing and must fit; charging the key size again
        // would spuriously fail with QuotaExceeded.
        let mut engine = Quota::new(12, 1024, 12).engine();
        let key = origin_key("https://example.com");
        engine.idb_open(None, &key, "db", 1).unwrap();
        engine
            .idb_create_store(None, &key, "db", "s", IdbStoreOptions::default())
            .unwrap();
        engine
            .idb_put(
                None,
                &key,
                "db",
                "s",
                Some(IdbKey::Text("k".into())),
                vec![b'a'; 10],
            )
            .unwrap();
        assert_eq!(engine.usage_for(None, &key).unwrap(), 12);
        assert_eq!(
            engine
                .idb_put(
                    None,
                    &key,
                    "db",
                    "s",
                    Some(IdbKey::Text("k".into())),
                    vec![b'b'; 10],
                )
                .unwrap(),
            IdbKey::Text("k".into())
        );
        assert_eq!(engine.usage_for(None, &key).unwrap(), 12);
        assert_eq!(
            engine
                .idb_get(None, &key, "db", "s", &IdbKey::Text("k".into()))
                .unwrap(),
            Some(vec![b'b'; 10])
        );
    }

    #[test]
    fn same_size_overwrite_in_full_pool_evicts_nobody() {
        // Each partition accounts 12 bytes (see the per-partition
        // test above); two partitions fill the 24-byte pool
        // exactly. A same-size overwrite in A grows nothing, so
        // it must succeed and leave B untouched — charging the
        // key size again would evict B despite the write fitting.
        let mut engine = Quota::new(24, 24, 24).engine();
        let a = origin_key("https://a.example.com");
        let b = origin_key("https://b.example.com");
        for site in [&a, &b] {
            engine.idb_open(None, site, "db", 1).unwrap();
            engine
                .idb_create_store(None, site, "db", "s", IdbStoreOptions::default())
                .unwrap();
            engine
                .idb_put(
                    None,
                    site,
                    "db",
                    "s",
                    Some(IdbKey::Text("k".into())),
                    vec![b'a'; 10],
                )
                .unwrap();
        }
        assert_eq!(engine.usage_for(None, &a).unwrap(), 12);
        assert_eq!(engine.usage_for(None, &b).unwrap(), 12);
        assert_eq!(
            engine
                .idb_put(
                    None,
                    &a,
                    "db",
                    "s",
                    Some(IdbKey::Text("k".into())),
                    vec![b'b'; 10],
                )
                .unwrap(),
            IdbKey::Text("k".into())
        );
        assert_eq!(engine.usage_for(None, &a).unwrap(), 12);
        assert_eq!(engine.usage_for(None, &b).unwrap(), 12);
        assert_eq!(
            engine
                .idb_get(None, &b, "db", "s", &IdbKey::Text("k".into()))
                .unwrap(),
            Some(vec![b'a'; 10])
        );
        assert_eq!(
            engine
                .idb_get(None, &a, "db", "s", &IdbKey::Text("k".into()))
                .unwrap(),
            Some(vec![b'b'; 10])
        );
    }

    #[test]
    fn get_all_respects_key_order_and_range() {
        let mut engine = engine();
        let key = origin_key("https://example.com");
        engine.idb_open(None, &key, "db", 1).unwrap();
        engine
            .idb_create_store(None, &key, "db", "s", IdbStoreOptions::default())
            .unwrap();
        for (record_key, value) in [
            (IdbKey::Text("b".into()), b"b".to_vec()),
            (IdbKey::Number(2.0), b"2".to_vec()),
            (IdbKey::Text("a".into()), b"a".to_vec()),
            (IdbKey::Number(1.0), b"1".to_vec()),
        ] {
            engine
                .idb_put(None, &key, "db", "s", Some(record_key), value)
                .unwrap();
        }
        let all = engine.idb_get_all(None, &key, "db", "s", None).unwrap();
        let keys: Vec<&IdbKey> = all.iter().map(|(k, _)| k).collect();
        assert_eq!(
            keys,
            vec![
                &IdbKey::Number(1.0),
                &IdbKey::Number(2.0),
                &IdbKey::Text("a".into()),
                &IdbKey::Text("b".into()),
            ]
        );
        let range = IdbKeyRange::bound(
            Some(IdbKey::Number(2.0)),
            Some(IdbKey::Text("a".into())),
            false,
            false,
        );
        let ranged = engine
            .idb_get_all(None, &key, "db", "s", Some(&range))
            .unwrap();
        assert_eq!(ranged.len(), 2);
        assert_eq!(ranged[0].1, b"2".to_vec());
        assert_eq!(ranged[1].1, b"a".to_vec());
    }

    #[test]
    fn delete_clear_and_delete_database() {
        let mut engine = engine();
        let key = origin_key("https://example.com");
        engine.idb_open(None, &key, "db", 1).unwrap();
        engine
            .idb_create_store(None, &key, "db", "s", IdbStoreOptions::default())
            .unwrap();
        engine
            .idb_put(
                None,
                &key,
                "db",
                "s",
                Some(IdbKey::Text("k".into())),
                b"v".to_vec(),
            )
            .unwrap();
        assert!(engine
            .idb_delete(None, &key, "db", "s", &IdbKey::Text("k".into()))
            .unwrap());
        assert!(!engine
            .idb_delete(None, &key, "db", "s", &IdbKey::Text("k".into()))
            .unwrap());
        engine
            .idb_put(
                None,
                &key,
                "db",
                "s",
                Some(IdbKey::Text("k2".into())),
                b"v".to_vec(),
            )
            .unwrap();
        engine.idb_clear(None, &key, "db", "s").unwrap();
        assert_eq!(engine.idb_count(None, &key, "db", "s").unwrap(), 0);
        engine.idb_delete_store(None, &key, "db", "s").unwrap();
        assert!(engine.idb_list_stores(None, &key, "db").unwrap().is_empty());
        engine.idb_delete_database(None, &key, "db").unwrap();
        assert!(engine.idb_list_databases(None, &key).unwrap().is_empty());
        // Deleting an absent database still succeeds.
        engine.idb_delete_database(None, &key, "db").unwrap();
    }

    #[test]
    fn missing_store_reads_error_instead_of_returning_empty() {
        let mut engine = engine();
        let key = origin_key("https://example.com");
        assert!(matches!(
            engine.idb_get(None, &key, "ghost", "s", &IdbKey::Text("k".into())),
            Err(StorageError::NotFound(_))
        ));
    }

    #[test]
    fn inline_key_path_extracts_and_injects_keys() {
        let mut engine = engine();
        let key = origin_key("https://example.com");
        engine.idb_open(None, &key, "db", 1).unwrap();
        engine
            .idb_create_store(
                None,
                &key,
                "db",
                "people",
                IdbStoreOptions {
                    auto_increment: false,
                    key_path: Some("meta.id".to_string()),
                },
            )
            .unwrap();
        let stored = engine
            .idb_put(
                None,
                &key,
                "db",
                "people",
                None,
                br#"{"meta":{"id":"ada"},"name":"Ada"}"#.to_vec(),
            )
            .unwrap();
        assert_eq!(stored, IdbKey::Text("ada".into()));
        assert!(engine
            .idb_get(None, &key, "db", "people", &IdbKey::Text("ada".into()))
            .unwrap()
            .is_some());
        // Explicit keys are rejected for inline-key stores.
        assert!(matches!(
            engine.idb_put(
                None,
                &key,
                "db",
                "people",
                Some(IdbKey::Text("x".into())),
                b"{}".to_vec()
            ),
            Err(StorageError::Data(_))
        ));
        // Auto-increment inline store injects the generated key.
        engine
            .idb_create_store(
                None,
                &key,
                "db",
                "auto_inline",
                IdbStoreOptions {
                    auto_increment: true,
                    key_path: Some("id".to_string()),
                },
            )
            .unwrap();
        let generated = engine
            .idb_put(
                None,
                &key,
                "db",
                "auto_inline",
                None,
                b"{\"name\":\"z\"}".to_vec(),
            )
            .unwrap();
        assert_eq!(generated, IdbKey::Number(1.0));
        let value = engine
            .idb_get(None, &key, "db", "auto_inline", &generated)
            .unwrap()
            .unwrap();
        let parsed: serde_json::Value = serde_json::from_slice(&value).unwrap();
        assert_eq!(parsed["id"], serde_json::json!(1.0));
        assert_eq!(parsed["name"], serde_json::json!("z"));
    }

    #[test]
    fn indexes_query_unique_and_multi_entry() {
        let mut engine = engine();
        let key = origin_key("https://example.com");
        engine.idb_open(None, &key, "db", 1).unwrap();
        engine
            .idb_create_store(None, &key, "db", "people", IdbStoreOptions::default())
            .unwrap();
        engine
            .idb_create_index(
                None,
                &key,
                "db",
                "people",
                "by_age",
                IdbIndexOptions {
                    key_path: "age".to_string(),
                    unique: false,
                    multi_entry: false,
                },
            )
            .unwrap();
        engine
            .idb_create_index(
                None,
                &key,
                "db",
                "people",
                "by_tag",
                IdbIndexOptions {
                    key_path: "tags".to_string(),
                    unique: false,
                    multi_entry: true,
                },
            )
            .unwrap();
        engine
            .idb_create_index(
                None,
                &key,
                "db",
                "people",
                "by_email",
                IdbIndexOptions {
                    key_path: "email".to_string(),
                    unique: true,
                    multi_entry: false,
                },
            )
            .unwrap();
        engine
            .idb_put(
                None,
                &key,
                "db",
                "people",
                Some(IdbKey::Number(1.0)),
                br#"{"age":30,"email":"a@x","tags":["red","blue"]}"#.to_vec(),
            )
            .unwrap();
        engine
            .idb_put(
                None,
                &key,
                "db",
                "people",
                Some(IdbKey::Number(2.0)),
                br#"{"age":20,"email":"b@x","tags":["blue"]}"#.to_vec(),
            )
            .unwrap();
        assert!(matches!(
            engine.idb_put(
                None,
                &key,
                "db",
                "people",
                Some(IdbKey::Number(3.0)),
                br#"{"age":40,"email":"a@x","tags":[]}"#.to_vec(),
            ),
            Err(StorageError::Constraint(_))
        ));
        let by_age = engine
            .idb_get_all_from_index(None, &key, "db", "people", "by_age", None)
            .unwrap();
        let ages: Vec<IdbKey> = by_age.iter().map(|record| record.key.clone()).collect();
        assert_eq!(ages, vec![IdbKey::Number(20.0), IdbKey::Number(30.0)]);
        let tagged = engine
            .idb_get_all_from_index(None, &key, "db", "people", "by_tag", None)
            .unwrap();
        assert_eq!(tagged.len(), 3, "multiEntry makes one entry per array item");
        let lookup = engine
            .idb_get_from_index(
                None,
                &key,
                "db",
                "people",
                "by_email",
                &IdbKey::Text("b@x".into()),
            )
            .unwrap()
            .unwrap();
        assert!(std::str::from_utf8(&lookup).unwrap().contains("\"age\":20"));
        assert_eq!(
            engine
                .idb_count_from_index(None, &key, "db", "people", "by_tag", None)
                .unwrap(),
            3
        );
        engine
            .idb_delete_index(None, &key, "db", "people", "by_age")
            .unwrap();
        assert_eq!(
            engine.idb_list_indexes(None, &key, "db", "people").unwrap(),
            vec!["by_email".to_string(), "by_tag".to_string()]
        );
    }

    #[test]
    fn transactions_are_atomic_across_requests() {
        let mut engine = engine();
        let key = origin_key("https://example.com");
        engine.idb_open(None, &key, "db", 1).unwrap();
        engine
            .idb_create_store(None, &key, "db", "items", IdbStoreOptions::default())
            .unwrap();
        let results = engine
            .idb_transaction(
                None,
                &key,
                "db",
                vec![
                    IdbTxOp::Put {
                        store: "items".to_string(),
                        key: Some(IdbKey::Text("a".into())),
                        value: b"one".to_vec(),
                    },
                    IdbTxOp::Put {
                        store: "items".to_string(),
                        key: Some(IdbKey::Text("b".into())),
                        value: b"two".to_vec(),
                    },
                    IdbTxOp::Get {
                        store: "items".to_string(),
                        key: IdbKey::Text("a".into()),
                    },
                    IdbTxOp::GetAllKeys {
                        store: "items".to_string(),
                        range: None,
                    },
                    IdbTxOp::Count {
                        store: "items".to_string(),
                        range: None,
                    },
                ],
            )
            .unwrap();
        assert_eq!(results[2], IdbTxResult::Value(Some(b"one".to_vec())));
        assert_eq!(
            results[3],
            IdbTxResult::Keys(vec![IdbKey::Text("a".into()), IdbKey::Text("b".into())])
        );
        assert_eq!(results[4], IdbTxResult::Count(2));
        // A failure mid-batch rolls the whole transaction back.
        let failed = engine.idb_transaction(
            None,
            &key,
            "db",
            vec![
                IdbTxOp::Put {
                    store: "items".to_string(),
                    key: Some(IdbKey::Text("c".into())),
                    value: b"three".to_vec(),
                },
                IdbTxOp::Delete {
                    store: "missing".to_string(),
                    key: IdbKey::Text("x".into()),
                },
            ],
        );
        assert!(matches!(failed, Err(StorageError::NotFound(_))));
        assert_eq!(engine.idb_count(None, &key, "db", "items").unwrap(), 2);
        assert!(engine
            .idb_get(None, &key, "db", "items", &IdbKey::Text("c".into()))
            .unwrap()
            .is_none());
    }

    #[test]
    fn cursors_iterate_directions_and_delete_current() {
        let mut engine = engine();
        let key = origin_key("https://example.com");
        engine.idb_open(None, &key, "db", 1).unwrap();
        engine
            .idb_create_store(None, &key, "db", "s", IdbStoreOptions::default())
            .unwrap();
        for (record_key, value) in [("a", "1"), ("b", "2"), ("c", "3")] {
            engine
                .idb_put(
                    None,
                    &key,
                    "db",
                    "s",
                    Some(IdbKey::Text(record_key.into())),
                    value.as_bytes().to_vec(),
                )
                .unwrap();
        }
        let mut cursor = engine
            .idb_open_cursor(
                None,
                &key,
                "db",
                "s",
                None,
                None,
                IdbCursorDirection::Next,
                false,
            )
            .unwrap();
        assert_eq!(cursor.key, Some(IdbKey::Text("a".into())));
        assert_eq!(cursor.value, Some(b"1".to_vec()));
        cursor = engine
            .idb_cursor_continue(None, &key, cursor.id, 1)
            .unwrap();
        assert_eq!(cursor.key, Some(IdbKey::Text("b".into())));
        let other = origin_key("https://other.example");
        assert!(matches!(
            engine.idb_cursor_continue(None, &other, cursor.id, 1),
            Err(StorageError::NotFound(_))
        ));
        assert!(matches!(
            engine.idb_cursor_delete(None, &other, cursor.id),
            Err(StorageError::NotFound(_))
        ));
        assert!(matches!(
            engine.idb_cursor_close(None, &other, cursor.id),
            Err(StorageError::NotFound(_))
        ));
        assert!(engine
            .idb_get(None, &key, "db", "s", &IdbKey::Text("b".into()))
            .unwrap()
            .is_some());
        engine.idb_cursor_delete(None, &key, cursor.id).unwrap();
        assert!(engine
            .idb_get(None, &key, "db", "s", &IdbKey::Text("b".into()))
            .unwrap()
            .is_none());
        let reverse = engine
            .idb_open_cursor(
                None,
                &key,
                "db",
                "s",
                None,
                None,
                IdbCursorDirection::Prev,
                true,
            )
            .unwrap();
        assert_eq!(reverse.key, Some(IdbKey::Text("c".into())));
        assert_eq!(reverse.value, None);
        let done = engine
            .idb_cursor_continue(None, &key, reverse.id, 10)
            .unwrap();
        assert_eq!(done.id, 0);
        assert_eq!(done.key, None);
        assert!(
            !engine.idb_cursor_close(None, &key, reverse.id).unwrap(),
            "exhausted cursor handle is already gone"
        );
    }

    #[test]
    fn upgrade_applies_atomically_and_rolls_back_on_failure() {
        let mut engine = engine();
        let key = origin_key("https://example.com");
        let created = engine
            .idb_upgrade(
                None,
                &key,
                "db",
                1,
                &[IdbSchemaOp::CreateStore {
                    store: "items".to_string(),
                    options: IdbStoreOptions::default(),
                }],
            )
            .unwrap();
        assert_eq!(created, (None, 1));
        engine
            .idb_put(
                None,
                &key,
                "db",
                "items",
                Some(IdbKey::Text("a".into())),
                b"1".to_vec(),
            )
            .unwrap();
        let failed = engine.idb_upgrade(
            None,
            &key,
            "db",
            2,
            &[
                IdbSchemaOp::CreateStore {
                    store: "next".to_string(),
                    options: IdbStoreOptions::default(),
                },
                IdbSchemaOp::CreateStore {
                    store: "items".to_string(),
                    options: IdbStoreOptions::default(),
                },
            ],
        );
        assert!(matches!(failed, Err(StorageError::Constraint(_))));
        assert_eq!(
            engine.idb_database_version(None, &key, "db").unwrap(),
            Some(1)
        );
        assert_eq!(
            engine.idb_list_stores(None, &key, "db").unwrap(),
            vec!["items".to_string()]
        );
        assert!(engine
            .idb_get(None, &key, "db", "items", &IdbKey::Text("a".into()))
            .unwrap()
            .is_some());
        let upgraded = engine
            .idb_upgrade(
                None,
                &key,
                "db",
                2,
                &[
                    IdbSchemaOp::CreateStore {
                        store: "next".to_string(),
                        options: IdbStoreOptions::default(),
                    },
                    IdbSchemaOp::CreateIndex {
                        store: "items".to_string(),
                        index: "by_value".to_string(),
                        options: IdbIndexOptions {
                            key_path: "value".to_string(),
                            unique: false,
                            multi_entry: false,
                        },
                    },
                ],
            )
            .unwrap();
        assert_eq!(upgraded, (Some(1), 2));
        assert_eq!(
            engine.idb_list_indexes(None, &key, "db", "items").unwrap(),
            vec!["by_value".to_string()]
        );
    }
}
