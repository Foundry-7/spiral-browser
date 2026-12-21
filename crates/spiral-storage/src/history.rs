//! Profile-partitioned browsing history (M3-02).
//!
//! History is browser-process state, not web storage: it is
//! partitioned by profile (the persistent profile keeps it
//! across sessions via snapshot; the ephemeral profile keeps
//! it in memory only and destroys it with the session, exactly
//! like pool storage) rather than by origin. The engine's
//! snapshot contract is mirrored: validate-before-replace on
//! restore, format versioning, and the ephemeral profile
//! refusing durable snapshots in both directions.
//!
//! Entries are kept oldest→newest internally; queries return
//! newest first, the order every history UI presents. A
//! re-navigation to the URL already at the head (reload)
//! updates that entry's title/timestamp instead of appending
//! a duplicate, matching browser behaviour. The store is
//! capped; the oldest entries are dropped past the cap.

use serde::{Deserialize, Serialize};

use crate::config::ProfileMode;
use crate::error::{Result, StorageError};

/// Snapshot format version for [`HistoryStore::snapshot`].
const HISTORY_SNAPSHOT_FORMAT_VERSION: u32 = 1;

/// Maximum retained history entries per profile. Past the cap
/// the oldest entries are dropped on record.
pub const MAX_HISTORY_ENTRIES: usize = 10_000;

/// One visited page: URL and title as last seen, and when.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryEntry {
    /// Page URL (final URL after redirects, when known).
    pub url: String,
    /// Document title, or the URL when no title was observed.
    pub title: String,
    /// Visit time, unix seconds (caller-supplied clock,
    /// matching the storage engine's injectable-clock style).
    pub visited_at_unix: u64,
}

#[derive(Serialize, Deserialize)]
struct HistorySnapshot {
    format_version: u32,
    /// `true` = ephemeral profile. Recorded so a snapshot
    /// written by one profile kind can never be restored
    /// into the other: the profiles are different promises
    /// about the same bytes.
    ephemeral: bool,
    entries: Vec<HistoryEntry>,
}

/// Browsing history for one profile.
#[derive(Clone, Debug)]
pub struct HistoryStore {
    profile: ProfileMode,
    /// Oldest first; the head is the most recent visit.
    entries: Vec<HistoryEntry>,
}

impl HistoryStore {
    /// An empty history for `profile`.
    #[must_use]
    pub fn new(profile: ProfileMode) -> Self {
        Self {
            profile,
            entries: Vec::new(),
        }
    }

    /// The profile this store is partitioned under.
    #[must_use]
    pub fn profile(&self) -> ProfileMode {
        self.profile
    }

    /// Number of retained entries.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether no entries are retained.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Record a visit. Reloading the current head URL updates
    /// its title/timestamp in place; anything else appends,
    /// dropping the oldest entries past
    /// [`MAX_HISTORY_ENTRIES`]. Empty URLs are ignored:
    /// `about:blank`-style placeholder navigations are not
    /// history.
    pub fn record(&mut self, url: impl Into<String>, title: impl Into<String>, now: u64) {
        let url = url.into();
        if url.is_empty() {
            return;
        }
        let title = title.into();
        if let Some(head) = self.entries.last_mut() {
            if head.url == url {
                head.title = title;
                head.visited_at_unix = now;
                return;
            }
        }
        self.entries.push(HistoryEntry {
            url,
            title,
            visited_at_unix: now,
        });
        let excess = self.entries.len().saturating_sub(MAX_HISTORY_ENTRIES);
        if excess > 0 {
            self.entries.drain(0..excess);
        }
    }

    /// Most recent entries first, up to `limit`.
    #[must_use]
    pub fn recent(&self, limit: usize) -> Vec<HistoryEntry> {
        self.entries.iter().rev().take(limit).cloned().collect()
    }

    /// Newest-first entries whose URL or title contains
    /// `query` (ASCII case-insensitive), up to `limit`. An
    /// empty query matches everything (same as `recent`).
    #[must_use]
    pub fn search(&self, query: &str, limit: usize) -> Vec<HistoryEntry> {
        if query.is_empty() {
            return self.recent(limit);
        }
        let needle = query.to_ascii_lowercase();
        self.entries
            .iter()
            .rev()
            .filter(|entry| {
                entry.url.to_ascii_lowercase().contains(&needle)
                    || entry.title.to_ascii_lowercase().contains(&needle)
            })
            .take(limit)
            .cloned()
            .collect()
    }

    /// Drop every entry (the user's "clear history"; also
    /// what ending an ephemeral session amounts to).
    pub fn clear(&mut self) {
        self.entries.clear();
    }

    /// Serialise the store for durable keeping. The
    /// ephemeral profile refuses, mirroring the storage
    /// engine: its history must never reach disk.
    pub fn snapshot(&self) -> Result<Vec<u8>> {
        if !self.profile.allows_durable_storage() {
            return Err(StorageError::InvalidState(
                "the ephemeral profile never writes durable history snapshots".to_string(),
            ));
        }
        let snapshot = HistorySnapshot {
            format_version: HISTORY_SNAPSHOT_FORMAT_VERSION,
            ephemeral: false,
            entries: self.entries.clone(),
        };
        postcard::to_allocvec(&snapshot).map_err(|err| {
            StorageError::InvalidState(format!("history snapshot encode failed: {err}"))
        })
    }

    /// Replace the store's contents from a snapshot,
    /// validating format version, profile kind, entry count
    /// and non-empty URLs before anything changes: a
    /// rejected snapshot leaves the store exactly as it was.
    pub fn restore_snapshot(&mut self, bytes: &[u8]) -> Result<()> {
        if !self.profile.allows_durable_storage() {
            return Err(StorageError::InvalidState(
                "the ephemeral profile never restores durable history snapshots".to_string(),
            ));
        }
        let snapshot: HistorySnapshot = postcard::from_bytes(bytes).map_err(|err| {
            StorageError::InvalidState(format!("corrupt history snapshot: {err}"))
        })?;
        if snapshot.format_version != HISTORY_SNAPSHOT_FORMAT_VERSION {
            return Err(StorageError::InvalidState(format!(
                "unsupported history snapshot format version {} (expected {})",
                snapshot.format_version, HISTORY_SNAPSHOT_FORMAT_VERSION
            )));
        }
        if snapshot.ephemeral {
            return Err(StorageError::InvalidState(
                "history snapshot was written by the ephemeral profile".to_string(),
            ));
        }
        if snapshot.entries.len() > MAX_HISTORY_ENTRIES {
            return Err(StorageError::InvalidState(format!(
                "history snapshot holds {} entries, over the {} cap",
                snapshot.entries.len(),
                MAX_HISTORY_ENTRIES
            )));
        }
        if snapshot.entries.iter().any(|entry| entry.url.is_empty()) {
            return Err(StorageError::InvalidState(
                "history snapshot holds an entry with an empty URL".to_string(),
            ));
        }
        self.entries = snapshot.entries;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(url: &str, title: &str, at: u64) -> HistoryEntry {
        HistoryEntry {
            url: url.to_string(),
            title: title.to_string(),
            visited_at_unix: at,
        }
    }

    #[test]
    fn record_orders_newest_first_and_coalesces_reloads() {
        let mut store = HistoryStore::new(ProfileMode::Persistent);
        store.record("https://a.example/", "A", 10);
        store.record("https://b.example/", "B", 20);
        // Reload of the head updates in place, no duplicate.
        store.record("https://b.example/", "B (reloaded)", 30);
        assert_eq!(store.len(), 2);
        assert_eq!(
            store.recent(10),
            vec![
                entry("https://b.example/", "B (reloaded)", 30),
                entry("https://a.example/", "A", 10),
            ]
        );
        // Revisiting an older URL is a new visit, not a move.
        store.record("https://a.example/", "A again", 40);
        assert_eq!(store.len(), 3);
        assert_eq!(store.recent(1)[0].url, "https://a.example/");
    }

    #[test]
    fn record_ignores_empty_urls_and_caps_oldest() {
        let mut store = HistoryStore::new(ProfileMode::Persistent);
        store.record("", "blank", 1);
        assert!(store.is_empty());
        for i in 0..(MAX_HISTORY_ENTRIES + 5) {
            store.record(format!("https://e{i}.example/"), "", i as u64);
        }
        assert_eq!(store.len(), MAX_HISTORY_ENTRIES);
        assert_eq!(
            store.recent(1)[0].url,
            format!("https://e{}.example/", MAX_HISTORY_ENTRIES + 4)
        );
    }

    #[test]
    fn search_is_ascii_case_insensitive_over_url_and_title() {
        let mut store = HistoryStore::new(ProfileMode::Persistent);
        store.record("https://Example.org/Path", "Hello World", 1);
        store.record("https://other.example/", "unrelated", 2);
        let hits = store.search("example.ORG/path", 10);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].title, "Hello World");
        assert_eq!(store.search("WORLD", 10).len(), 1);
        assert!(store.search("absent", 10).is_empty());
        assert_eq!(store.search("", 1).len(), 1);
    }

    #[test]
    fn snapshot_round_trips_only_within_the_same_profile_kind() {
        let mut store = HistoryStore::new(ProfileMode::Persistent);
        store.record("https://a.example/", "A", 10);
        let bytes = store.snapshot().expect("snapshot");
        let mut restored = HistoryStore::new(ProfileMode::Persistent);
        restored.restore_snapshot(&bytes).expect("restore");
        assert_eq!(restored.recent(10), store.recent(10));

        // Ephemeral refuses both directions; its bytes would
        // be rejected by a persistent store as well (the
        // ephemeral flag is checked before entries load).
        let mut ephemeral = HistoryStore::new(ProfileMode::Ephemeral);
        ephemeral.record("https://a.example/", "A", 10);
        assert!(ephemeral.snapshot().is_err());
        assert!(ephemeral.restore_snapshot(&bytes).is_err());
        assert_eq!(
            ephemeral.recent(10).len(),
            1,
            "rejected restore changes nothing"
        );
    }

    #[test]
    fn corrupt_snapshot_leaves_store_unchanged() {
        let mut store = HistoryStore::new(ProfileMode::Persistent);
        store.record("https://keep.example/", "Keep", 5);
        assert!(store.restore_snapshot(b"not a snapshot").is_err());
        assert_eq!(
            store.recent(10),
            vec![entry("https://keep.example/", "Keep", 5)]
        );
        store.clear();
        assert!(store.is_empty());
    }
}
