//! Spiral Browser — Storage Suite (`spiral-storage`)
//!
//! Origin-partitioned web storage with quota and eviction:
//! Local Storage and Session Storage, an IndexedDB subset, and
//! an OPFS subset, all scoped by the `StorageKey` identity from
//! `spiral-context` (origin plus optional top-level-site
//! partition) and sharing one unified quota pool per partition.
//!
//! What is here (M2-09, extended in M3-10):
//!
//! - **Partitioning.** First-party storage is keyed by origin;
//!   third-party storage is additionally keyed by the embedding
//!   top-level site, so one tracker's storage cannot correlate
//!   across unrelated embedding sites. The navigation layer
//!   supplies the top-level site (registrable-domain computation
//!   is its job, not this crate's).
//! - **Quota and eviction.** Per-partition and pool quotas with
//!   whole-partition LRU eviction of best-effort data under
//!   pressure; partitions granted persistent durability are
//!   exempt. Writes that cannot fit fail atomically, evicting
//!   nobody if eviction cannot make room.
//! - **Web Storage.** Local Storage (pool-scoped) and Session
//!   Storage (session-scoped, own quota, cloned on tab
//!   duplication) with WHATWG insertion-order `key(n)` semantics.
//! - **IndexedDB subset.** Databases, out-of-line and inline
//!   `keyPath` object stores (JSON record values carry the
//!   inline/index keys), auto-increment generation, spec key
//!   ordering and key ranges, secondary indexes (unique and
//!   `multiEntry`), cursors with direction and delete, atomic
//!   `put_many` batches, and atomic multi-request transactions.
//! - **OPFS subset.** A per-partition directory/file tree with
//!   path normalisation that rejects escaping the root, and
//!   quota-atomic file writes.
//! - **Profiles.** The persistent profile keeps pool data across
//!   sessions and may snapshot it; the ephemeral
//!   (disposable-tab) profile scopes everything to a session,
//!   never grants durable storage, and refuses snapshots.
//! - **Durability policy.** [`StorageDurability`] and
//!   [`StorageKey`] live in `spiral-context` so this crate and
//!   M2-10's cookie jar share one definition; Cache Storage /
//!   Service Workers storage stay deferred until workers exist.
//!
//! Persistence is snapshot-based (`snapshot()` /
//! `restore_snapshot()`, postcard format version 2 since
//! M3-10): the browser process owns where the bytes land and
//! writes them atomically. The JavaScript bindings live in
//! `spiral-vortex` (`builtins::storage`); the browser mediates
//! them over the per-renderer page storage channel (ADR 0055).

pub mod config;
pub mod engine;
pub mod error;
pub mod history;
pub mod idb;
pub mod opfs;

pub use config::{ProfileMode, QuotaConfig, SessionId};
pub use engine::{StorageEngine, StorageEstimate};
pub use error::{Result, StorageError};
pub use history::{HistoryEntry, HistoryStore, MAX_HISTORY_ENTRIES};
pub use idb::{
    IdbCursor, IdbCursorDirection, IdbCursorEntry, IdbIndexOptions, IdbIndexRecord, IdbKey,
    IdbKeyRange, IdbSchemaOp, IdbStoreOptions, IdbTxOp, IdbTxResult,
};
pub use opfs::{OpfsEntry, OpfsNodeKind};
pub use spiral_context::{StorageDurability, StorageKey};
