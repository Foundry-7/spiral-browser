//! IndexedDB subset: databases, object stores, and records,
//! keyed by storage key inside the engine's unified quota pool.
//!
//! This is the IndexedDB storage model without the JavaScript
//! object surface (that binding lands with Vortex integration):
//!
//! - Keys are out-of-line only. Records are opaque byte strings;
//!   stores created with an inline `keyPath` are not modelled, and
//!   a put without a key therefore requires an auto-increment
//!   store.
//! - Key ordering follows IndexedDB: numbers before strings
//!   before arrays, strings compared by UTF-16 code unit (as
//!   JavaScript strings compare), arrays lexicographically.
//! - Single operations are auto-commit units. `idb_put_many`
//!   adds an atomic all-or-nothing batch. Multi-request
//!   transaction objects, indexes, and cursors are deferred to
//!   the JS binding layer; `idb_get_all` with an
//!   [`IdbKeyRange`] covers key-range reads meanwhile.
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
#[derive(Debug, Clone, PartialEq, Eq, Default)]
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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct IdbStoreOptions {
    /// Whether puts without a key generate the next numeric key
    /// for the store (starting at 1, skipping keys in use, and
    /// capped at the IndexedDB key-generator maximum).
    pub auto_increment: bool,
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

/// One object store: out-of-line keyed byte records.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct ObjectStore {
    pub(crate) auto_increment: bool,
    pub(crate) next_auto_key: u64,
    pub(crate) records: BTreeMap<IdbKey, Vec<u8>>,
}

impl ObjectStore {
    pub(crate) fn new(options: IdbStoreOptions) -> Self {
        Self {
            auto_increment: options.auto_increment,
            next_auto_key: 1,
            records: BTreeMap::new(),
        }
    }

    /// Accounted bytes: every record's key size plus value length.
    pub(crate) fn usage(&self) -> u64 {
        self.records
            .iter()
            .map(|(key, value)| key.size().saturating_add(value.len() as u64))
            .fold(0u64, u64::saturating_add)
    }

    /// Whether every stored key is valid (snapshot validation:
    /// keys are validated on write, so a snapshot carrying an
    /// invalid key was not produced by this engine).
    pub(crate) fn keys_valid(&self) -> bool {
        self.records.keys().all(IdbKey::is_valid)
    }

    /// The next unused auto-increment key at or after the store's
    /// counter, without mutating the store.
    pub(crate) fn peek_auto_key(&self) -> Result<IdbKey> {
        Self::auto_key_from(self.next_auto_key, |key| self.records.contains_key(key))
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
        self.ensure_capacity(&pool_key, store.len() as i128)?;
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

    /// Insert or replace one record. `record_key: None` uses the
    /// store's auto-increment generator and errors with
    /// [`StorageError::Data`] if the store has none, or
    /// [`StorageError::Constraint`] if the generator is
    /// exhausted. Returns the key the record was stored under.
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
        let (resolved, delta) = {
            let object_store = self.idb_store(&pool_key, database, store)?;
            let resolved = match record_key {
                Some(candidate) => {
                    if !candidate.is_valid() {
                        return Err(StorageError::Data(
                            "record key is not a valid IndexedDB key".to_string(),
                        ));
                    }
                    candidate
                }
                None => {
                    if !object_store.auto_increment {
                        return Err(StorageError::Data(format!(
                            "store \"{store}\" requires an explicit key"
                        )));
                    }
                    object_store.peek_auto_key()?
                }
            };
            let delta = match object_store.records.get(&resolved) {
                Some(old_value) => value.len() as i128 - old_value.len() as i128,
                None => resolved.size() as i128 + value.len() as i128,
            };
            (resolved, delta)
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
    /// is validated and the quota delta computed before anything
    /// is written, so a failing batch changes nothing. Returns
    /// the keys the records were stored under, in batch order.
    pub fn idb_put_many(
        &mut self,
        session: Option<SessionId>,
        key: &StorageKey,
        database: &str,
        store: &str,
        records: Vec<(Option<IdbKey>, Vec<u8>)>,
    ) -> Result<Vec<IdbKey>> {
        let pool_key = self.pool_key(session, key)?;
        // Simulate against a scratch ledger of key → value length
        // so duplicates inside the batch and the auto-increment
        // generator behave exactly as the real insert will.
        let (resolved_keys, delta) = {
            let object_store = self.idb_store(&pool_key, database, store)?;
            let mut simulated: BTreeMap<IdbKey, u64> = object_store
                .records
                .iter()
                .map(|(k, v)| (k.clone(), v.len() as u64))
                .collect();
            let mut next_auto = object_store.next_auto_key;
            let mut resolved_keys = Vec::with_capacity(records.len());
            for (record_key, value) in &records {
                let resolved = match record_key {
                    Some(candidate) => {
                        if !candidate.is_valid() {
                            return Err(StorageError::Data(
                                "record key is not a valid IndexedDB key".to_string(),
                            ));
                        }
                        candidate.clone()
                    }
                    None => {
                        if !object_store.auto_increment {
                            return Err(StorageError::Data(format!(
                                "store \"{store}\" requires an explicit key"
                            )));
                        }
                        ObjectStore::auto_key_from(next_auto, |candidate| {
                            simulated.contains_key(candidate)
                        })?
                    }
                };
                next_auto = ObjectStore::counter_after_key(next_auto, &resolved);
                simulated.insert(resolved.clone(), value.len() as u64);
                resolved_keys.push(resolved);
            }
            let simulated_usage: u128 = simulated
                .iter()
                .map(|(k, len)| (k.size() as u128) + (*len as u128))
                .sum();
            let current = object_store.usage() as i128;
            let delta = simulated_usage as i128 - current;
            (resolved_keys, delta)
        };
        self.ensure_capacity(&pool_key, delta)?;
        let partition = self.get_or_create_partition(&pool_key);
        let object_store = partition
            .idbs
            .get_mut(database)
            .and_then(|db| db.stores.get_mut(store))
            .expect("store existence checked above");
        for (resolved, (_, value)) in resolved_keys.iter().zip(records) {
            object_store.note_key_used(resolved);
            object_store.records.insert(resolved.clone(), value);
        }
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
}
