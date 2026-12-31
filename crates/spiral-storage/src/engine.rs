//! The storage engine: origin-partitioned areas sharing one
//! quota pool, with LRU eviction, durability policy, and
//! snapshot-based persistence.
//!
//! Model (Storage Standard, simplified to what this codebase can
//! use honestly today):
//!
//! - Every storage area is scoped by a `StorageKey` from
//!   `spiral-context` (origin plus optional top-level-site
//!   partition). Local Storage, IndexedDB, and OPFS for one key
//!   form one partition sharing one quota.
//! - Partitions track a logical last-access tick (no wall clock:
//!   ordering is what eviction needs, and a counter is
//!   deterministic in tests). Every operation against a partition
//!   refreshes it.
//! - Under quota pressure the engine evicts whole best-effort
//!   partitions, least-recently-used first, never the partition
//!   being written and never a partition granted persistent
//!   durability. Eviction is planned before it is applied: if
//!   freeing every candidate still cannot fit the write, the
//!   write fails with nothing evicted and nothing written.
//! - Session Storage is scoped by `(SessionId, StorageKey)`, has
//!   its own quota, is never evicted by pool pressure, and is
//!   excluded from snapshots (it dies with the session, by spec).
//! - The profile decides the pool's session scoping: persistent
//!   profiles scope the pool by storage key alone; the ephemeral
//!   (disposable-tab) profile additionally scopes it by session
//!   and forbids durable storage entirely. Passing a session to a
//!   persistent-profile pool operation, or omitting it under the
//!   ephemeral profile, is an `InvalidState` error rather than a
//!   silent mis-scoping.
//!
//! Persistence is snapshot-based: `snapshot()` serialises the
//! durable pool (postcard, format version 2) for the browser
//! process to store atomically; `restore_snapshot()` validates
//! quota and key invariants before replacing pool state. There
//! is no direct file I/O in this crate — where bytes land is the
//! browser process's decision, and the ephemeral profile refuses
//! to produce a snapshot at all.

use std::collections::{BTreeMap, HashMap};

use serde::{Deserialize, Serialize};
use spiral_context::{Origin, StorageDurability, StorageKey};

use crate::config::{ProfileMode, QuotaConfig, SessionId};
use crate::error::{Result, StorageError};
use crate::idb::IdbDb;
use crate::opfs::OpfsNode;

/// The pool identity of one partition: session scope (present
/// only under the ephemeral profile) plus the storage key.
pub(crate) type PoolKey = (Option<SessionId>, StorageKey);

/// One Web Storage area (local or session): entries plus their
/// insertion order, for `key(n)`/`length` semantics. Invariant:
/// `order` holds exactly the entry keys, in first-insertion
/// order; re-setting a key does not move it.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct WebArea {
    entries: BTreeMap<String, String>,
    order: Vec<String>,
}

impl WebArea {
    /// Accounted bytes: UTF-8 key length plus value length per
    /// entry. (Browsers account UTF-16 code units; the engine's
    /// byte accounting is documented in `config`.)
    pub(crate) fn usage(&self) -> u64 {
        self.entries
            .iter()
            .map(|(k, v)| (k.len() + v.len()) as u64)
            .fold(0u64, u64::saturating_add)
    }

    pub(crate) fn get(&self, item: &str) -> Option<&String> {
        self.entries.get(item)
    }

    /// Insert or replace; returns the size delta in bytes.
    pub(crate) fn set(&mut self, item: &str, value: &str) -> i128 {
        let new_size = (item.len() + value.len()) as i128;
        match self.entries.get(item) {
            Some(old) => {
                let delta = new_size - (item.len() + old.len()) as i128;
                self.entries.insert(item.to_string(), value.to_string());
                delta
            }
            None => {
                self.entries.insert(item.to_string(), value.to_string());
                self.order.push(item.to_string());
                new_size
            }
        }
    }

    pub(crate) fn remove(&mut self, item: &str) {
        if self.entries.remove(item).is_some() {
            self.order.retain(|existing| existing != item);
        }
    }

    pub(crate) fn clear(&mut self) {
        self.entries.clear();
        self.order.clear();
    }

    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    pub(crate) fn key_at(&self, index: usize) -> Option<&String> {
        self.order.get(index)
    }

    pub(crate) fn keys(&self) -> Vec<String> {
        self.order.clone()
    }

    /// Whether the insertion-order invariant holds (snapshot
    /// validation).
    pub(crate) fn is_consistent(&self) -> bool {
        if self.order.len() != self.entries.len() {
            return false;
        }
        let mut seen = std::collections::HashSet::new();
        self.order
            .iter()
            .all(|key| self.entries.contains_key(key) && seen.insert(key.clone()))
    }
}

/// One storage-key partition: local storage, IndexedDB
/// databases, and the OPFS tree under one durability class.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Partition {
    pub(crate) local: WebArea,
    pub(crate) idbs: BTreeMap<String, IdbDb>,
    pub(crate) opfs_root: OpfsNode,
    pub(crate) durability: StorageDurability,
    pub(crate) last_access: u64,
}

impl Default for Partition {
    fn default() -> Self {
        Self {
            local: WebArea::default(),
            idbs: BTreeMap::new(),
            opfs_root: OpfsNode::empty_root(),
            durability: StorageDurability::BestEffort,
            last_access: 0,
        }
    }
}

impl Partition {
    /// Total accounted bytes across every area in the partition.
    pub(crate) fn usage(&self) -> u64 {
        let idb_total = self
            .idbs
            .values()
            .map(IdbDb::usage)
            .fold(0u64, u64::saturating_add);
        self.local
            .usage()
            .saturating_add(idb_total)
            .saturating_add(self.opfs_root.usage())
    }
}

/// A point-in-time usage report (the `navigator.storage.estimate`
/// shape): bytes in use against the pool quota.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StorageEstimate {
    /// Accounted bytes currently stored.
    pub usage_bytes: u64,
    /// The applicable quota (the pool total; session-scoped
    /// under the ephemeral profile).
    pub quota_bytes: u64,
    /// Number of storage partitions holding data in scope.
    pub partition_count: usize,
}

/// The persisted form of the pool: versioned postcard of the
/// durable partitions, keyed by serialised storage key.
#[derive(Serialize, Deserialize)]
struct PersistedSnapshot {
    format_version: u32,
    clock: u64,
    partitions: BTreeMap<String, Partition>,
}

const SNAPSHOT_FORMAT_VERSION: u32 = 2;

/// One open IndexedDB cursor snapshot held by the engine
/// (not persisted: cursor handles are process-local).
#[derive(Debug)]
pub(crate) struct CursorState {
    pub(crate) pool_key: PoolKey,
    pub(crate) database: String,
    pub(crate) store: String,
    pub(crate) entries: Vec<crate::idb::IdbCursorEntry>,
    pub(crate) position: usize,
}

/// The origin-partitioned storage engine. Single-threaded by
/// design: the browser process owns one engine behind its own
/// synchronisation, as it owns the DOM.
#[derive(Debug)]
pub struct StorageEngine {
    profile: ProfileMode,
    config: QuotaConfig,
    partitions: HashMap<PoolKey, Partition>,
    session_areas: HashMap<(SessionId, StorageKey), WebArea>,
    pub(crate) cursor_states: HashMap<u64, CursorState>,
    pub(crate) next_cursor_id: u64,
    clock: u64,
}

impl StorageEngine {
    /// Create an engine with the default quotas
    /// ([`QuotaConfig::default`]).
    #[must_use]
    pub fn new(profile: ProfileMode) -> Self {
        Self {
            profile,
            config: QuotaConfig::default(),
            partitions: HashMap::new(),
            session_areas: HashMap::new(),
            cursor_states: HashMap::new(),
            next_cursor_id: 1,
            clock: 0,
        }
    }

    /// Create an engine with explicit quotas.
    pub fn with_config(profile: ProfileMode, config: QuotaConfig) -> Result<Self> {
        config.validate()?;
        Ok(Self {
            profile,
            config,
            partitions: HashMap::new(),
            session_areas: HashMap::new(),
            cursor_states: HashMap::new(),
            next_cursor_id: 1,
            clock: 0,
        })
    }

    /// The profile this engine runs under.
    #[must_use]
    pub fn profile(&self) -> ProfileMode {
        self.profile
    }

    /// The quota configuration in effect.
    #[must_use]
    pub fn config(&self) -> &QuotaConfig {
        &self.config
    }

    /// Resolve the caller's session scoping into a pool key,
    /// enforcing the profile: persistent profiles take no session
    /// for pool storage; the ephemeral profile requires one.
    pub(crate) fn pool_key(&self, session: Option<SessionId>, key: &StorageKey) -> Result<PoolKey> {
        match self.profile {
            ProfileMode::Persistent => {
                if session.is_some() {
                    return Err(StorageError::InvalidState(
                        "pool storage is not session-scoped under the persistent profile; pass None"
                            .to_string(),
                    ));
                }
                Ok((None, key.clone()))
            }
            ProfileMode::Ephemeral => match session {
                Some(session_id) => Ok((Some(session_id), key.clone())),
                None => Err(StorageError::InvalidState(
                    "pool storage is session-scoped under the ephemeral profile; pass a SessionId"
                        .to_string(),
                )),
            },
        }
    }

    pub(crate) fn partition_of(&self, pool_key: &PoolKey) -> Option<&Partition> {
        self.partitions.get(pool_key)
    }

    pub(crate) fn partition_of_mut(&mut self, pool_key: &PoolKey) -> Option<&mut Partition> {
        self.partitions.get_mut(pool_key)
    }

    /// Fetch or create the partition for a write path. Creation
    /// stamps a fresh access tick.
    pub(crate) fn get_or_create_partition(&mut self, pool_key: &PoolKey) -> &mut Partition {
        if !self.partitions.contains_key(pool_key) {
            self.clock = self.clock.saturating_add(1);
            let tick = self.clock;
            let partition = self
                .partitions
                .entry(pool_key.clone())
                .or_insert_with(|| Partition {
                    last_access: tick,
                    ..Partition::default()
                });
            return partition;
        }
        self.partitions
            .get_mut(pool_key)
            .expect("existence checked above")
    }

    /// Refresh a partition's recency tick (reads count as access,
    /// which is what keeps hot partitions out of the eviction
    /// lead). No-op for absent partitions.
    pub(crate) fn touch(&mut self, pool_key: &PoolKey) {
        if self.partitions.contains_key(pool_key) {
            self.clock = self.clock.saturating_add(1);
            let tick = self.clock;
            if let Some(partition) = self.partitions.get_mut(pool_key) {
                partition.last_access = tick;
            }
        }
    }

    fn total_usage(&self) -> u64 {
        self.partitions
            .values()
            .map(Partition::usage)
            .fold(0u64, u64::saturating_add)
    }

    /// Make room for a write growing the target partition by
    /// `delta` bytes (negative deltas always fit). Checks the
    /// per-partition quota first — a write that can never fit
    /// must not evict anyone — then plans whole-partition LRU
    /// eviction of best-effort data. Evictions are only applied
    /// once the plan is known to suffice.
    pub(crate) fn ensure_capacity(&mut self, target: &PoolKey, delta: i128) -> Result<()> {
        if delta <= 0 {
            return Ok(());
        }
        let delta_u = delta as u128;
        let current = self.partition_of(target).map(Partition::usage).unwrap_or(0) as u128;
        let projected_partition = current + delta_u;
        if projected_partition > self.config.per_partition_bytes as u128 {
            return Err(StorageError::QuotaExceeded {
                requested_bytes: projected_partition.min(u64::MAX as u128) as u64,
                quota_bytes: self.config.per_partition_bytes,
            });
        }
        let total = self.total_usage() as u128;
        let projected_total = total + delta_u;
        if projected_total <= self.config.total_bytes as u128 {
            return Ok(());
        }
        let needed = projected_total - self.config.total_bytes as u128;
        // Candidates: other partitions, evictable durability,
        // holding bytes, oldest access first. The tie-break on
        // the serialised key keeps eviction order deterministic.
        let mut candidates: Vec<(u64, String, PoolKey, u64)> = self
            .partitions
            .iter()
            .filter(|(pool_key, partition)| {
                *pool_key != target && partition.durability.is_evictable() && partition.usage() > 0
            })
            .map(|(pool_key, partition)| {
                (
                    partition.last_access,
                    pool_key.1.serialise(),
                    pool_key.clone(),
                    partition.usage(),
                )
            })
            .collect();
        candidates.sort_by(|left, right| left.0.cmp(&right.0).then_with(|| left.1.cmp(&right.1)));
        let mut freed: u128 = 0;
        let mut evict: Vec<PoolKey> = Vec::new();
        for (_, _, pool_key, usage) in candidates {
            if freed >= needed {
                break;
            }
            freed += usage as u128;
            evict.push(pool_key);
        }
        if freed < needed {
            return Err(StorageError::QuotaExceeded {
                requested_bytes: projected_total.min(u64::MAX as u128) as u64,
                quota_bytes: self.config.total_bytes,
            });
        }
        for pool_key in evict {
            self.partitions.remove(&pool_key);
        }
        Ok(())
    }

    /// Evict least-recently-used best-effort partitions until the
    /// pool fits `target_bytes` (or only persistent/empty
    /// partitions remain). Returns how many partitions were
    /// evicted. Used by the browser process under device storage
    /// pressure, outside any single write.
    pub fn run_eviction(&mut self, target_bytes: u64) -> usize {
        let mut evicted = 0;
        loop {
            if self.total_usage() <= target_bytes {
                return evicted;
            }
            let victim: Option<PoolKey> = self
                .partitions
                .iter()
                .filter(|(_, partition)| {
                    partition.durability.is_evictable() && partition.usage() > 0
                })
                .min_by(|(left_key, left), (right_key, right)| {
                    left.last_access
                        .cmp(&right.last_access)
                        .then_with(|| left_key.1.serialise().cmp(&right_key.1.serialise()))
                })
                .map(|(pool_key, _)| pool_key.clone());
            match victim {
                Some(pool_key) => {
                    self.partitions.remove(&pool_key);
                    evicted += 1;
                }
                None => return evicted,
            }
        }
    }

    // -----------------------------------------------------------------
    // Local Storage (WHATWG Web Storage, pool-scoped)
    // -----------------------------------------------------------------

    /// Read a local-storage item. Absent item → `Ok(None)`.
    pub fn local_get(
        &mut self,
        session: Option<SessionId>,
        key: &StorageKey,
        item: &str,
    ) -> Result<Option<String>> {
        let pool_key = self.pool_key(session, key)?;
        let value = self
            .partition_of(&pool_key)
            .and_then(|partition| partition.local.get(item))
            .cloned();
        self.touch(&pool_key);
        Ok(value)
    }

    /// Set a local-storage item, enforcing quota atomically: on
    /// [`StorageError::QuotaExceeded`] any previous value is
    /// unchanged.
    pub fn local_set(
        &mut self,
        session: Option<SessionId>,
        key: &StorageKey,
        item: &str,
        value: &str,
    ) -> Result<()> {
        let pool_key = self.pool_key(session, key)?;
        let delta = {
            let usage_delta = match self.partition_of(&pool_key) {
                Some(partition) => match partition.local.get(item) {
                    Some(old) => {
                        (item.len() + value.len()) as i128 - (item.len() + old.len()) as i128
                    }
                    None => (item.len() + value.len()) as i128,
                },
                None => (item.len() + value.len()) as i128,
            };
            usage_delta
        };
        self.ensure_capacity(&pool_key, delta)?;
        let partition = self.get_or_create_partition(&pool_key);
        partition.local.set(item, value);
        self.touch(&pool_key);
        Ok(())
    }

    /// Remove a local-storage item; removing an absent item is a
    /// no-op.
    pub fn local_remove(
        &mut self,
        session: Option<SessionId>,
        key: &StorageKey,
        item: &str,
    ) -> Result<()> {
        let pool_key = self.pool_key(session, key)?;
        if let Some(partition) = self.partition_of_mut(&pool_key) {
            partition.local.remove(item);
        }
        self.touch(&pool_key);
        Ok(())
    }

    /// Remove every local-storage item in the partition (other
    /// areas — IndexedDB, OPFS — are unaffected).
    pub fn local_clear(&mut self, session: Option<SessionId>, key: &StorageKey) -> Result<()> {
        let pool_key = self.pool_key(session, key)?;
        if let Some(partition) = self.partition_of_mut(&pool_key) {
            partition.local.clear();
        }
        self.touch(&pool_key);
        Ok(())
    }

    /// Number of local-storage items in the partition.
    pub fn local_length(&mut self, session: Option<SessionId>, key: &StorageKey) -> Result<usize> {
        let pool_key = self.pool_key(session, key)?;
        let len = self
            .partition_of(&pool_key)
            .map_or(0, |partition| partition.local.len());
        self.touch(&pool_key);
        Ok(len)
    }

    /// The item key at `index` in insertion order, or `None` when
    /// out of range.
    pub fn local_key(
        &mut self,
        session: Option<SessionId>,
        key: &StorageKey,
        index: usize,
    ) -> Result<Option<String>> {
        let pool_key = self.pool_key(session, key)?;
        let found = self
            .partition_of(&pool_key)
            .and_then(|partition| partition.local.key_at(index))
            .cloned();
        self.touch(&pool_key);
        Ok(found)
    }

    /// Every local-storage item key in insertion order.
    pub fn local_keys(
        &mut self,
        session: Option<SessionId>,
        key: &StorageKey,
    ) -> Result<Vec<String>> {
        let pool_key = self.pool_key(session, key)?;
        let keys = self
            .partition_of(&pool_key)
            .map_or_else(Vec::new, |partition| partition.local.keys());
        self.touch(&pool_key);
        Ok(keys)
    }

    // -----------------------------------------------------------------
    // Session Storage (scoped by session, own quota)
    // -----------------------------------------------------------------

    fn session_area<'a>(
        areas: &'a HashMap<(SessionId, StorageKey), WebArea>,
        session: SessionId,
        key: &StorageKey,
    ) -> Option<&'a WebArea> {
        areas.get(&(session, key.clone()))
    }

    /// Read a session-storage item. Absent item → `None`.
    pub fn session_get(
        &mut self,
        session: SessionId,
        key: &StorageKey,
        item: &str,
    ) -> Option<String> {
        Self::session_area(&self.session_areas, session, key)
            .and_then(|area| area.get(item))
            .cloned()
    }

    /// Set a session-storage item under the session-area quota;
    /// on overflow the previous value is unchanged.
    pub fn session_set(
        &mut self,
        session: SessionId,
        key: &StorageKey,
        item: &str,
        value: &str,
    ) -> Result<()> {
        let area_key = (session, key.clone());
        let projected = match self.session_areas.get(&area_key) {
            Some(area) => {
                let old_size = area
                    .get(item)
                    .map_or(0, |old| (item.len() + old.len()) as i128);
                area.usage() as i128 - old_size + (item.len() + value.len()) as i128
            }
            None => (item.len() + value.len()) as i128,
        };
        if projected > self.config.session_area_bytes as i128 {
            return Err(StorageError::QuotaExceeded {
                requested_bytes: projected.max(0).min(u64::MAX as i128) as u64,
                quota_bytes: self.config.session_area_bytes,
            });
        }
        self.session_areas
            .entry(area_key)
            .or_default()
            .set(item, value);
        Ok(())
    }

    /// Remove a session-storage item; absent is a no-op.
    pub fn session_remove(&mut self, session: SessionId, key: &StorageKey, item: &str) {
        if let Some(area) = self.session_areas.get_mut(&(session, key.clone())) {
            area.remove(item);
        }
    }

    /// Remove every session-storage item for one key in a session.
    pub fn session_clear(&mut self, session: SessionId, key: &StorageKey) {
        if let Some(area) = self.session_areas.get_mut(&(session, key.clone())) {
            area.clear();
        }
    }

    /// Number of session-storage items for one key in a session.
    pub fn session_length(&self, session: SessionId, key: &StorageKey) -> usize {
        Self::session_area(&self.session_areas, session, key).map_or(0, WebArea::len)
    }

    /// The session-storage item key at `index`, or `None`.
    pub fn session_key(
        &self,
        session: SessionId,
        key: &StorageKey,
        index: usize,
    ) -> Option<String> {
        Self::session_area(&self.session_areas, session, key)
            .and_then(|area| area.key_at(index))
            .cloned()
    }

    /// Every session-storage item key for one key in a session.
    pub fn session_keys(&self, session: SessionId, key: &StorageKey) -> Vec<String> {
        Self::session_area(&self.session_areas, session, key).map_or_else(Vec::new, WebArea::keys)
    }

    /// Clone one session's session-scoped data into another
    /// session, replacing any data the target already holds (the
    /// HTML spec's tab-duplication clone): session-storage areas
    /// always, and under the ephemeral profile the session's pool
    /// partitions too. Under the persistent profile pool storage
    /// is shared by design and unaffected.
    pub fn duplicate_session(&mut self, from: SessionId, to: SessionId) {
        if from == to {
            return;
        }
        let clones: Vec<((SessionId, StorageKey), WebArea)> = self
            .session_areas
            .iter()
            .filter(|((session, _), _)| *session == from)
            .map(|((_, key), area)| ((to, key.clone()), area.clone()))
            .collect();
        self.session_areas.retain(|(session, _), _| *session != to);
        for (area_key, area) in clones {
            self.session_areas.insert(area_key, area);
        }
        if self.profile.is_ephemeral() {
            let pool_clones: Vec<(PoolKey, Partition)> = self
                .partitions
                .iter()
                .filter(|((session, _), _)| *session == Some(from))
                .map(|((_, key), partition)| ((Some(to), key.clone()), partition.clone()))
                .collect();
            self.partitions
                .retain(|(session, _), _| *session != Some(to));
            for (pool_key, partition) in pool_clones {
                self.partitions.insert(pool_key, partition);
            }
        }
    }

    /// End a session: drop its session-storage areas and, under
    /// the ephemeral profile, all of its pool partitions. Under
    /// the persistent profile pool data survives, exactly as
    /// local storage survives a tab closing.
    pub fn end_session(&mut self, session: SessionId) {
        self.session_areas.retain(|(id, _), _| *id != session);
        if self.profile.is_ephemeral() {
            self.partitions.retain(|(id, _), _| *id != Some(session));
        }
    }

    // -----------------------------------------------------------------
    // Durability, estimates, clearing
    // -----------------------------------------------------------------

    /// The durability classification of a partition. Absent
    /// partitions report the default, best-effort.
    pub fn durability(
        &self,
        session: Option<SessionId>,
        key: &StorageKey,
    ) -> Result<StorageDurability> {
        let pool_key = self.pool_key(session, key)?;
        Ok(self
            .partition_of(&pool_key)
            .map_or(StorageDurability::BestEffort, |partition| {
                partition.durability
            }))
    }

    /// Set a partition's durability classification, creating the
    /// (empty) partition if needed so the classification sticks.
    /// Granting persistent durability under the ephemeral profile
    /// is an `InvalidState` error — that profile promises nothing
    /// outlives the session. Classifying a partition ephemeral
    /// under the persistent profile exempts it from snapshots.
    pub fn set_durability(
        &mut self,
        session: Option<SessionId>,
        key: &StorageKey,
        durability: StorageDurability,
    ) -> Result<()> {
        let pool_key = self.pool_key(session, key)?;
        if durability == StorageDurability::Persistent && !self.profile.allows_durable_storage() {
            return Err(StorageError::InvalidState(
                "persistent durability cannot be granted under the ephemeral profile".to_string(),
            ));
        }
        let partition = self.get_or_create_partition(&pool_key);
        partition.durability = durability;
        self.touch(&pool_key);
        Ok(())
    }

    /// Request durable storage for a partition (the
    /// `navigator.storage.persist()` outcome): grants persistent
    /// durability and returns `true` under the persistent
    /// profile; under the ephemeral profile grants nothing and
    /// returns `false`.
    pub fn persist(&mut self, session: Option<SessionId>, key: &StorageKey) -> Result<bool> {
        let pool_key = self.pool_key(session, key)?;
        if !self.profile.allows_durable_storage() {
            return Ok(false);
        }
        let partition = self.get_or_create_partition(&pool_key);
        partition.durability = StorageDurability::Persistent;
        self.touch(&pool_key);
        Ok(true)
    }

    /// Whether durable storage has been granted to a partition.
    pub fn persisted(&self, session: Option<SessionId>, key: &StorageKey) -> Result<bool> {
        Ok(self.durability(session, key)? == StorageDurability::Persistent)
    }

    /// Usage estimate for the pool (or, under the ephemeral
    /// profile, for the given session's pool partitions).
    pub fn estimate(&self, session: Option<SessionId>) -> Result<StorageEstimate> {
        // Validate scoping with a throwaway key lookup: pool_key
        // needs a key, so validate directly instead.
        match self.profile {
            ProfileMode::Persistent => {
                if session.is_some() {
                    return Err(StorageError::InvalidState(
                        "pool storage is not session-scoped under the persistent profile; pass None"
                            .to_string(),
                    ));
                }
            }
            ProfileMode::Ephemeral => {
                if session.is_none() {
                    return Err(StorageError::InvalidState(
                        "pool storage is session-scoped under the ephemeral profile; pass a SessionId"
                            .to_string(),
                    ));
                }
            }
        }
        let (usage_bytes, partition_count) = match self.profile {
            ProfileMode::Persistent => (
                self.total_usage(),
                self.partitions.values().filter(|p| p.usage() > 0).count(),
            ),
            ProfileMode::Ephemeral => {
                let scoped: Vec<&Partition> = self
                    .partitions
                    .iter()
                    .filter(|((id, _), _)| *id == session)
                    .map(|(_, partition)| partition)
                    .collect();
                (
                    scoped
                        .iter()
                        .map(|p| p.usage())
                        .fold(0u64, u64::saturating_add),
                    scoped.iter().filter(|p| p.usage() > 0).count(),
                )
            }
        };
        Ok(StorageEstimate {
            usage_bytes,
            quota_bytes: self.config.total_bytes,
            partition_count,
        })
    }

    /// Accounted bytes of one partition (0 when absent).
    pub fn usage_for(&self, session: Option<SessionId>, key: &StorageKey) -> Result<u64> {
        let pool_key = self.pool_key(session, key)?;
        Ok(self.partition_of(&pool_key).map_or(0, Partition::usage))
    }

    /// Remove one whole partition (local storage, IndexedDB, and
    /// OPFS together). Session-storage areas are not touched.
    pub fn clear_partition(&mut self, session: Option<SessionId>, key: &StorageKey) -> Result<()> {
        let pool_key = self.pool_key(session, key)?;
        self.partitions.remove(&pool_key);
        Ok(())
    }

    /// Remove every trace of one origin: all of its pool
    /// partitions (every top-site partition, every session scope)
    /// and all of its session-storage areas. Returns how many
    /// pool partitions were removed. This is the "clear site
    /// data" operation.
    pub fn clear_origin(&mut self, origin: &Origin) -> usize {
        let before = self.partitions.len();
        self.partitions.retain(|(_, key), _| key.origin() != origin);
        self.session_areas
            .retain(|(_, key), _| key.origin() != origin);
        before - self.partitions.len()
    }

    // -----------------------------------------------------------------
    // Snapshot persistence
    // -----------------------------------------------------------------

    /// Serialise the durable pool for the browser process to
    /// store. Partitions classified ephemeral are excluded (they
    /// promised not to outlive the session); session-storage
    /// areas are always excluded. Under the ephemeral profile
    /// this is an `InvalidState` error: a disposable session must
    /// never produce durable bytes.
    pub fn snapshot(&self) -> Result<Vec<u8>> {
        if !self.profile.allows_durable_storage() {
            return Err(StorageError::InvalidState(
                "the ephemeral profile never writes durable snapshots".to_string(),
            ));
        }
        let partitions: BTreeMap<String, Partition> = self
            .partitions
            .iter()
            .filter(|(_, partition)| partition.durability.allows_durable_storage())
            .map(|((_, key), partition)| (key.serialise(), partition.clone()))
            .collect();
        let snapshot = PersistedSnapshot {
            format_version: SNAPSHOT_FORMAT_VERSION,
            clock: self.clock,
            partitions,
        };
        postcard::to_allocvec(&snapshot)
            .map_err(|err| StorageError::InvalidState(format!("snapshot encode failed: {err}")))
    }

    /// Replace the pool with a snapshot's contents, validating
    /// format version, key serialisations, Web Storage order
    /// invariants, IndexedDB key validity, and both quotas
    /// before anything changes: a rejected snapshot leaves the
    /// engine exactly as it was. Session-storage areas and the
    /// profile are unaffected.
    pub fn restore_snapshot(&mut self, bytes: &[u8]) -> Result<()> {
        if !self.profile.allows_durable_storage() {
            return Err(StorageError::InvalidState(
                "the ephemeral profile never restores durable snapshots".to_string(),
            ));
        }
        let snapshot: PersistedSnapshot = postcard::from_bytes(bytes)
            .map_err(|err| StorageError::InvalidState(format!("corrupt snapshot: {err}")))?;
        if snapshot.format_version != SNAPSHOT_FORMAT_VERSION {
            return Err(StorageError::InvalidState(format!(
                "unsupported snapshot format version {} (expected {})",
                snapshot.format_version, SNAPSHOT_FORMAT_VERSION
            )));
        }
        let mut restored: HashMap<PoolKey, Partition> = HashMap::new();
        let mut total: u64 = 0;
        for (serialised, partition) in &snapshot.partitions {
            let key = StorageKey::parse(serialised).ok_or_else(|| {
                StorageError::InvalidState(format!(
                    "corrupt snapshot: unparsable storage key \"{serialised}\""
                ))
            })?;
            if !partition.local.is_consistent() {
                return Err(StorageError::InvalidState(
                    "corrupt snapshot: inconsistent web storage area".to_string(),
                ));
            }
            if !partition.idbs.values().all(IdbDb::keys_valid) {
                return Err(StorageError::InvalidState(
                    "corrupt snapshot: invalid IndexedDB key".to_string(),
                ));
            }
            let usage = partition.usage();
            if usage > self.config.per_partition_bytes {
                return Err(StorageError::QuotaExceeded {
                    requested_bytes: usage,
                    quota_bytes: self.config.per_partition_bytes,
                });
            }
            total = total.saturating_add(usage);
            if total > self.config.total_bytes {
                return Err(StorageError::QuotaExceeded {
                    requested_bytes: total,
                    quota_bytes: self.config.total_bytes,
                });
            }
            restored.insert((None, key), partition.clone());
        }
        self.partitions = restored;
        self.cursor_states.clear();
        self.clock = snapshot.clock;
        Ok(())
    }
}

/// Test support shared by the module test suites: quota helpers
/// and origin keys, so every module pins the same tiny limits.
#[cfg(test)]
pub(crate) mod test_support {
    use super::*;

    /// Small explicit quotas for deterministic eviction tests.
    #[derive(Debug, Clone, Copy)]
    pub(crate) struct Quota {
        pub(crate) per_partition: u64,
        pub(crate) total: u64,
        pub(crate) session_area: u64,
    }

    impl Quota {
        pub(crate) fn tiny() -> Self {
            Self {
                per_partition: 4096,
                total: 8192,
                session_area: 4096,
            }
        }

        pub(crate) fn new(per_partition: u64, total: u64, session_area: u64) -> Self {
            Self {
                per_partition,
                total,
                session_area,
            }
        }

        pub(crate) fn config(&self) -> QuotaConfig {
            QuotaConfig::new(self.per_partition, self.total, self.session_area)
        }
        pub(crate) fn engine(&self) -> StorageEngine {
            StorageEngine::with_config(ProfileMode::Persistent, self.config())
                .expect("test quota valid")
        }
        pub(crate) fn ephemeral(&self) -> StorageEngine {
            StorageEngine::with_config(ProfileMode::Ephemeral, self.config())
                .expect("test quota valid")
        }
    }

    pub(crate) fn origin_key(url: &str) -> StorageKey {
        StorageKey::first_party(Origin::parse(url).expect("test origin parses"))
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::{origin_key, Quota};
    use super::*;

    fn key(url: &str) -> StorageKey {
        origin_key(url)
    }

    #[test]
    fn local_storage_set_get_remove_clear_and_order() {
        let mut engine = StorageEngine::new(ProfileMode::Persistent);
        let site = key("https://example.com");
        assert_eq!(engine.local_get(None, &site, "a").unwrap(), None);

        engine.local_set(None, &site, "b", "2").unwrap();
        engine.local_set(None, &site, "a", "1").unwrap();
        engine.local_set(None, &site, "b", "two").unwrap();
        assert_eq!(
            engine.local_get(None, &site, "b").unwrap(),
            Some("two".to_string())
        );
        // Re-setting does not move the key.
        assert_eq!(
            engine.local_keys(None, &site).unwrap(),
            vec!["b".to_string(), "a".to_string()]
        );
        assert_eq!(engine.local_length(None, &site).unwrap(), 2);
        assert_eq!(
            engine.local_key(None, &site, 1).unwrap(),
            Some("a".to_string())
        );
        assert_eq!(engine.local_key(None, &site, 9).unwrap(), None);

        engine.local_remove(None, &site, "a").unwrap();
        engine.local_remove(None, &site, "absent").unwrap();
        assert_eq!(
            engine.local_keys(None, &site).unwrap(),
            vec!["b".to_string()]
        );
        engine.local_clear(None, &site).unwrap();
        assert_eq!(engine.local_length(None, &site).unwrap(), 0);
    }

    #[test]
    fn partitions_isolate_third_party_storage_per_top_site() {
        let mut engine = StorageEngine::new(ProfileMode::Persistent);
        let tracker = Origin::parse("https://tracker.example.net").unwrap();
        let news = StorageKey::partitioned(
            tracker.clone(),
            Origin::parse("https://news.example.org").unwrap(),
        );
        let blog = StorageKey::partitioned(
            tracker.clone(),
            Origin::parse("https://blog.example.org").unwrap(),
        );
        let first_party = StorageKey::first_party(tracker);

        engine.local_set(None, &news, "id", "news-value").unwrap();
        engine.local_set(None, &blog, "id", "blog-value").unwrap();
        engine
            .local_set(None, &first_party, "id", "first-value")
            .unwrap();

        assert_eq!(
            engine.local_get(None, &news, "id").unwrap(),
            Some("news-value".to_string())
        );
        assert_eq!(
            engine.local_get(None, &blog, "id").unwrap(),
            Some("blog-value".to_string())
        );
        assert_eq!(
            engine.local_get(None, &first_party, "id").unwrap(),
            Some("first-value".to_string())
        );
    }

    #[test]
    fn per_partition_quota_failure_preserves_previous_value() {
        // 20-byte partition quota, generous total.
        let mut engine = Quota::new(20, 1 << 20, 20).engine();
        let site = key("https://example.com");
        engine.local_set(None, &site, "k", "1234567890").unwrap();
        // Growing "k" past 20 bytes must fail atomically.
        assert!(matches!(
            engine.local_set(None, &site, "k", &"x".repeat(30)),
            Err(StorageError::QuotaExceeded { .. })
        ));
        assert_eq!(
            engine.local_get(None, &site, "k").unwrap(),
            Some("1234567890".to_string())
        );
        // Shrinking always fits.
        engine.local_set(None, &site, "k", "tiny").unwrap();
        assert_eq!(
            engine.local_get(None, &site, "k").unwrap(),
            Some("tiny".to_string())
        );
    }

    #[test]
    fn total_quota_evicts_lru_best_effort_partition() {
        // Total 100 bytes; each value below is 40 bytes accounted
        // (1-byte key + 39-byte value).
        let mut engine = Quota::new(100, 100, 100).engine();
        let a = key("https://a.example.com");
        let b = key("https://b.example.com");
        let c = key("https://c.example.com");
        let value = "x".repeat(39);
        engine.local_set(None, &a, "k", &value).unwrap();
        engine.local_set(None, &b, "k", &value).unwrap();
        // Touch a so b becomes the least recently used.
        assert!(engine.local_get(None, &a, "k").unwrap().is_some());
        // Writing c needs 40 more bytes than the pool has free;
        // b (LRU) must be evicted whole, a must survive.
        engine.local_set(None, &c, "k", &value).unwrap();
        assert_eq!(engine.local_get(None, &b, "k").unwrap(), None);
        assert!(engine.local_get(None, &a, "k").unwrap().is_some());
        assert!(engine.local_get(None, &c, "k").unwrap().is_some());
        let estimate = engine.estimate(None).unwrap();
        assert_eq!(estimate.usage_bytes, 80);
        assert_eq!(estimate.quota_bytes, 100);
        assert_eq!(estimate.partition_count, 2);
    }

    #[test]
    fn persistent_partitions_are_exempt_from_eviction() {
        let mut engine = Quota::new(100, 100, 100).engine();
        let kept = key("https://kept.example.com");
        let other = key("https://other.example.com");
        let writer = key("https://writer.example.com");
        let value = "x".repeat(39);
        engine.local_set(None, &kept, "k", &value).unwrap();
        assert!(engine.persist(None, &kept).unwrap());
        engine.local_set(None, &other, "k", &value).unwrap();
        // kept is LRU but persistent; other must go instead.
        engine.local_set(None, &writer, "k", &value).unwrap();
        assert!(engine.persisted(None, &kept).unwrap());
        assert!(engine.local_get(None, &kept, "k").unwrap().is_some());
        assert_eq!(engine.local_get(None, &other, "k").unwrap(), None);
    }

    #[test]
    fn write_that_cannot_fit_evicts_nobody() {
        let mut engine = Quota::new(100, 100, 100).engine();
        let a = key("https://a.example.com");
        let b = key("https://b.example.com");
        let value = "x".repeat(39);
        engine.local_set(None, &a, "k", &value).unwrap();
        assert!(engine.persist(None, &a).unwrap());
        engine.local_set(None, &b, "k", &value).unwrap();
        assert!(engine.persist(None, &b).unwrap());
        // Both existing partitions are persistent; a third write
        // cannot evict either, must fail, and must evict nothing.
        let c = key("https://c.example.com");
        assert!(matches!(
            engine.local_set(None, &c, "k", &value),
            Err(StorageError::QuotaExceeded { .. })
        ));
        assert!(engine.local_get(None, &a, "k").unwrap().is_some());
        assert!(engine.local_get(None, &b, "k").unwrap().is_some());
        assert_eq!(engine.local_get(None, &c, "k").unwrap(), None);
    }

    #[test]
    fn run_eviction_respects_durability_and_target() {
        let mut engine = Quota::new(1000, 1000, 1000).engine();
        let a = key("https://a.example.com");
        let b = key("https://b.example.com");
        engine.local_set(None, &a, "k", &"x".repeat(39)).unwrap();
        engine.local_set(None, &b, "k", &"x".repeat(39)).unwrap();
        assert!(engine.persist(None, &b).unwrap());
        // Target 0: a is evicted, b (persistent) stays despite
        // the impossible target.
        assert_eq!(engine.run_eviction(0), 1);
        assert_eq!(engine.local_get(None, &a, "k").unwrap(), None);
        assert!(engine.local_get(None, &b, "k").unwrap().is_some());
    }

    #[test]
    fn session_storage_scoped_by_session_and_quota() {
        let mut engine = Quota::new(1000, 1000, 20).engine();
        let site = key("https://example.com");
        let (one, two) = (SessionId(1), SessionId(2));
        engine.session_set(one, &site, "k", "one").unwrap();
        engine.session_set(two, &site, "k", "two").unwrap();
        assert_eq!(engine.session_get(one, &site, "k"), Some("one".into()));
        assert_eq!(engine.session_get(two, &site, "k"), Some("two".into()));
        assert_eq!(engine.session_length(one, &site), 1);
        assert_eq!(engine.session_key(one, &site, 0), Some("k".into()));

        // Session quota failure preserves the old value.
        assert!(matches!(
            engine.session_set(one, &site, "k", &"x".repeat(30)),
            Err(StorageError::QuotaExceeded { .. })
        ));
        assert_eq!(engine.session_get(one, &site, "k"), Some("one".into()));

        engine.session_remove(one, &site, "k");
        assert_eq!(engine.session_get(one, &site, "k"), None);
        // The other session is untouched.
        assert_eq!(engine.session_get(two, &site, "k"), Some("two".into()));
        engine.session_clear(two, &site);
        assert_eq!(engine.session_length(two, &site), 0);
    }

    #[test]
    fn duplicate_session_clones_session_areas_only() {
        let mut engine = StorageEngine::new(ProfileMode::Persistent);
        let site = key("https://example.com");
        let (from, to) = (SessionId(1), SessionId(2));
        engine.session_set(from, &site, "k", "value").unwrap();
        engine.session_set(to, &site, "k", "stale").unwrap();
        engine.duplicate_session(from, to);
        assert_eq!(engine.session_get(to, &site, "k"), Some("value".into()));
        // The clone is independent: clearing the source keeps it.
        engine.session_clear(from, &site);
        assert_eq!(engine.session_get(to, &site, "k"), Some("value".into()));
    }

    #[test]
    fn duplicate_session_clones_ephemeral_pool_partitions() {
        let mut engine = Quota::tiny().ephemeral();
        let site = key("https://example.com");
        let (from, to) = (SessionId(1), SessionId(2));
        engine
            .local_set(Some(from), &site, "k", "from-pool")
            .unwrap();
        engine
            .local_set(Some(to), &site, "k", "stale-pool")
            .unwrap();
        engine.duplicate_session(from, to);
        assert_eq!(
            engine.local_get(Some(to), &site, "k").unwrap(),
            Some("from-pool".to_string())
        );
        engine.end_session(from);
        assert_eq!(
            engine.local_get(Some(to), &site, "k").unwrap(),
            Some("from-pool".to_string())
        );
    }

    #[test]
    fn end_session_keeps_pool_data_under_persistent_profile() {
        let mut engine = StorageEngine::new(ProfileMode::Persistent);
        let site = key("https://example.com");
        let session = SessionId(9);
        engine.local_set(None, &site, "k", "kept").unwrap();
        engine.session_set(session, &site, "k", "gone").unwrap();
        engine.end_session(session);
        assert_eq!(
            engine.local_get(None, &site, "k").unwrap(),
            Some("kept".to_string())
        );
        assert_eq!(engine.session_get(session, &site, "k"), None);
    }

    #[test]
    fn ephemeral_profile_scopes_everything_to_the_session() {
        let mut engine = Quota::tiny().ephemeral();
        let site = key("https://example.com");
        let (one, two) = (SessionId(1), SessionId(2));

        // Pool ops without a session are refused, not mis-scoped.
        assert!(matches!(
            engine.local_set(None, &site, "k", "v"),
            Err(StorageError::InvalidState(_))
        ));
        engine.local_set(Some(one), &site, "k", "one").unwrap();
        engine.local_set(Some(two), &site, "k", "two").unwrap();
        assert_eq!(
            engine.local_get(Some(one), &site, "k").unwrap(),
            Some("one".to_string())
        );

        // Durable storage is never granted or snapshotted.
        assert!(!engine.persist(Some(one), &site).unwrap());
        assert!(!engine.persisted(Some(one), &site).unwrap());
        assert!(matches!(
            engine.set_durability(Some(one), &site, StorageDurability::Persistent),
            Err(StorageError::InvalidState(_))
        ));
        assert!(engine.snapshot().is_err());

        // Estimates are session-scoped here.
        assert!(engine.estimate(None).is_err());
        let estimate = engine.estimate(Some(one)).unwrap();
        assert_eq!(
            estimate.usage_bytes,
            engine.usage_for(Some(one), &site).unwrap()
        );

        engine.end_session(one);
        assert_eq!(engine.local_get(Some(one), &site, "k").unwrap(), None);
        assert_eq!(
            engine.local_get(Some(two), &site, "k").unwrap(),
            Some("two".to_string())
        );
    }

    #[test]
    fn persistent_profile_rejects_session_scoped_pool_ops() {
        let mut engine = StorageEngine::new(ProfileMode::Persistent);
        let site = key("https://example.com");
        assert!(matches!(
            engine.local_set(Some(SessionId(1)), &site, "k", "v"),
            Err(StorageError::InvalidState(_))
        ));
        assert!(engine.estimate(Some(SessionId(1))).is_err());
    }

    #[test]
    fn durability_defaults_and_classification() {
        let mut engine = StorageEngine::new(ProfileMode::Persistent);
        let site = key("https://example.com");
        assert_eq!(
            engine.durability(None, &site).unwrap(),
            StorageDurability::BestEffort
        );
        engine
            .set_durability(None, &site, StorageDurability::Ephemeral)
            .unwrap();
        assert_eq!(
            engine.durability(None, &site).unwrap(),
            StorageDurability::Ephemeral
        );
        assert!(engine.persist(None, &site).unwrap());
        assert_eq!(
            engine.durability(None, &site).unwrap(),
            StorageDurability::Persistent
        );
    }

    #[test]
    fn snapshot_round_trip_restores_pool_but_not_sessions() {
        let mut engine = StorageEngine::new(ProfileMode::Persistent);
        let site = key("https://example.com");
        let tracker = StorageKey::partitioned(
            Origin::parse("https://tracker.example.net").unwrap(),
            Origin::parse("https://news.example.org").unwrap(),
        );
        engine.local_set(None, &site, "local", "value").unwrap();
        assert!(engine.persist(None, &site).unwrap());
        engine
            .local_set(None, &tracker, "local", "partitioned")
            .unwrap();
        engine
            .session_set(SessionId(3), &site, "s", "session-only")
            .unwrap();
        let bytes = engine.snapshot().unwrap();

        let mut restored = StorageEngine::new(ProfileMode::Persistent);
        restored.restore_snapshot(&bytes).unwrap();
        assert_eq!(
            restored.local_get(None, &site, "local").unwrap(),
            Some("value".to_string())
        );
        assert!(restored.persisted(None, &site).unwrap());
        assert_eq!(
            restored.local_get(None, &tracker, "local").unwrap(),
            Some("partitioned".to_string())
        );
        // Session storage never enters a snapshot.
        assert_eq!(restored.session_get(SessionId(3), &site, "s"), None);
        assert_eq!(
            restored.durability(None, &tracker).unwrap(),
            StorageDurability::BestEffort
        );
    }

    #[test]
    fn snapshot_excludes_ephemeral_classified_partitions() {
        let mut engine = StorageEngine::new(ProfileMode::Persistent);
        let site = key("https://example.com");
        engine.local_set(None, &site, "k", "kept").unwrap();
        engine
            .set_durability(None, &site, StorageDurability::Ephemeral)
            .unwrap();
        let bytes = engine.snapshot().unwrap();
        let mut restored = StorageEngine::new(ProfileMode::Persistent);
        restored.restore_snapshot(&bytes).unwrap();
        assert_eq!(restored.local_get(None, &site, "k").unwrap(), None);
    }

    #[test]
    fn corrupt_or_foreign_snapshot_is_rejected_without_changes() {
        let mut engine = StorageEngine::new(ProfileMode::Persistent);
        let site = key("https://example.com");
        engine.local_set(None, &site, "k", "original").unwrap();

        assert!(matches!(
            engine.restore_snapshot(b"not a snapshot at all"),
            Err(StorageError::InvalidState(_))
        ));
        assert_eq!(
            engine.local_get(None, &site, "k").unwrap(),
            Some("original".to_string())
        );

        // Truncated genuine snapshot also fails cleanly.
        let bytes = engine.snapshot().unwrap();
        let truncated = &bytes[..bytes.len() / 2];
        assert!(engine.restore_snapshot(truncated).is_err());
        assert_eq!(
            engine.local_get(None, &site, "k").unwrap(),
            Some("original".to_string())
        );

        // A snapshot that fits a bigger quota but not this
        // engine's must not partially apply.
        let mut small = Quota::new(8, 8, 8).engine();
        small.restore_snapshot(&bytes).unwrap_err();
        assert_eq!(small.local_get(None, &site, "k").unwrap(), None);
    }

    #[test]
    fn clear_origin_removes_every_partition_and_session_area() {
        let mut engine = StorageEngine::new(ProfileMode::Persistent);
        let origin = Origin::parse("https://example.com").unwrap();
        let first = StorageKey::first_party(origin.clone());
        let partitioned = StorageKey::partitioned(
            origin.clone(),
            Origin::parse("https://other.example.org").unwrap(),
        );
        let unrelated = key("https://unrelated.example.net");
        engine.local_set(None, &first, "k", "v").unwrap();
        engine.local_set(None, &partitioned, "k", "v").unwrap();
        engine.local_set(None, &unrelated, "k", "v").unwrap();
        engine.session_set(SessionId(1), &first, "k", "v").unwrap();

        assert_eq!(engine.clear_origin(&origin), 2);
        assert_eq!(engine.local_get(None, &first, "k").unwrap(), None);
        assert_eq!(engine.local_get(None, &partitioned, "k").unwrap(), None);
        assert_eq!(engine.session_get(SessionId(1), &first, "k"), None);
        assert_eq!(
            engine.local_get(None, &unrelated, "k").unwrap(),
            Some("v".to_string())
        );
    }

    #[test]
    fn clear_partition_drops_all_areas_together() {
        let mut engine = StorageEngine::new(ProfileMode::Persistent);
        let site = key("https://example.com");
        engine.local_set(None, &site, "k", "v").unwrap();
        engine.idb_open(None, &site, "db", 1).unwrap();
        engine.opfs_write_file(None, &site, "f.txt", b"x").unwrap();
        engine.clear_partition(None, &site).unwrap();
        assert_eq!(engine.local_get(None, &site, "k").unwrap(), None);
        assert!(engine.idb_list_databases(None, &site).unwrap().is_empty());
        assert!(engine.opfs_list_dir(None, &site, "").unwrap().is_empty());
        assert_eq!(engine.usage_for(None, &site).unwrap(), 0);
    }

    #[test]
    fn combined_pool_quota_spans_areas() {
        // Local storage alone would fit; together with OPFS it
        // must not exceed the shared partition quota.
        let mut engine = Quota::new(40, 1 << 20, 40).engine();
        let site = key("https://example.com");
        engine.local_set(None, &site, "k", &"x".repeat(20)).unwrap();
        // 21 bytes used; a 25-byte file (plus name) exceeds 40.
        assert!(matches!(
            engine.opfs_write_file(None, &site, "f", &[b'y'; 25]),
            Err(StorageError::QuotaExceeded { .. })
        ));
        assert_eq!(
            engine.local_get(None, &site, "k").unwrap(),
            Some("x".repeat(20))
        );
    }

    #[test]
    fn constructors_report_profile_and_config() {
        let engine = StorageEngine::new(ProfileMode::Ephemeral);
        assert_eq!(engine.profile(), ProfileMode::Ephemeral);
        assert_eq!(engine.config(), &QuotaConfig::default());
        assert!(matches!(
            StorageEngine::with_config(ProfileMode::Persistent, QuotaConfig::new(0, 10, 10)),
            Err(StorageError::InvalidConfig(_))
        ));
    }
}
