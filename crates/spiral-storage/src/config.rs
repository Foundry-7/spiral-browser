//! Engine configuration: profile mode, quota limits, and session
//! identity.
//!
//! The profile mode is the June packet's ephemeral/disposable-tab
//! semantics as an engine-wide setting (task M2-09):
//!
//! - [`ProfileMode::Persistent`] — the normal profile. Local
//!   Storage, IndexedDB, and OPFS data are keyed by storage key
//!   alone, may be written to durable storage (see
//!   [`StorageEngine::snapshot`](crate::StorageEngine::snapshot)),
//!   and survive tabs closing. Session Storage is still scoped to
//!   a session, as the HTML spec requires.
//! - [`ProfileMode::Ephemeral`] — the disposable-tab profile.
//!   Everything is additionally scoped to a session, nothing may
//!   be granted durable storage, and ending a session destroys
//!   all of its data across every area.

use std::fmt;

use crate::error::{Result, StorageError};

/// Identifies one browsing session (a tab's session-storage
/// lifetime). Session Storage areas are scoped by
/// `(SessionId, StorageKey)`; under the ephemeral profile every
/// area is. The engine treats the id as opaque — the browser
/// process allocates it (tab creation, tab duplication).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SessionId(pub u64);

impl fmt::Display for SessionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Whether the engine keeps data between sessions or destroys it
/// with the session (the ephemeral/disposable-tab profile).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProfileMode {
    /// Normal profile: durable-capable, session-independent pool
    /// storage.
    Persistent,
    /// Disposable profile: all storage is session-scoped and is
    /// destroyed when the session ends; durable storage is never
    /// granted.
    Ephemeral,
}

impl ProfileMode {
    /// Whether this profile destroys a session's pool storage
    /// when the session ends.
    #[must_use]
    pub fn is_ephemeral(self) -> bool {
        matches!(self, Self::Ephemeral)
    }

    /// Whether this profile may write to durable storage and
    /// grant persistent storage. Only the persistent profile may;
    /// the ephemeral profile must refuse both.
    #[must_use]
    pub fn allows_durable_storage(self) -> bool {
        matches!(self, Self::Persistent)
    }
}

/// Quota limits, in bytes. Usage is accounted as stored bytes —
/// key and value lengths for Web Storage, key plus value lengths
/// for IndexedDB records, file contents plus entry-name lengths
/// for OPFS — summed into one unified pool per partition, as the
/// Storage Standard models it, rather than per-technology quotas.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QuotaConfig {
    /// Maximum bytes one storage-key partition (local storage +
    /// IndexedDB + OPFS combined) may hold.
    pub per_partition_bytes: u64,
    /// Maximum bytes across all partitions in the pool.
    pub total_bytes: u64,
    /// Maximum bytes one session-storage area may hold.
    pub session_area_bytes: u64,
}

impl QuotaConfig {
    /// Build a configuration from explicit limits. Validation
    /// happens in [`QuotaConfig::validate`] (called by the engine
    /// constructor), not here, so callers can assemble and adjust
    /// a config before handing it over.
    #[must_use]
    pub fn new(per_partition_bytes: u64, total_bytes: u64, session_area_bytes: u64) -> Self {
        Self {
            per_partition_bytes,
            total_bytes,
            session_area_bytes,
        }
    }

    /// Check the limits are usable: every limit positive, and the
    /// per-partition limit no larger than the total pool (a
    /// partition that can never fit needs an explicit error, not
    /// permanent quota denials).
    pub fn validate(&self) -> Result<()> {
        if self.per_partition_bytes == 0 || self.total_bytes == 0 || self.session_area_bytes == 0 {
            return Err(StorageError::InvalidConfig(
                "quota limits must all be positive".to_string(),
            ));
        }
        if self.per_partition_bytes > self.total_bytes {
            return Err(StorageError::InvalidConfig(format!(
                "per-partition quota {} exceeds total quota {}",
                self.per_partition_bytes, self.total_bytes
            )));
        }
        Ok(())
    }
}

impl Default for QuotaConfig {
    /// Spiral's shipped defaults: 10 MiB per partition, 250 MiB
    /// pool, 5 MiB per session-storage area. These are policy
    /// starting points, not spec values; the browser process may
    /// override them per device class.
    fn default() -> Self {
        Self {
            per_partition_bytes: 10 * 1024 * 1024,
            total_bytes: 250 * 1024 * 1024,
            session_area_bytes: 5 * 1024 * 1024,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_id_display_and_equality() {
        assert_eq!(format!("{}", SessionId(7)), "7");
        assert_eq!(SessionId(7), SessionId(7));
        assert_ne!(SessionId(7), SessionId(8));
    }

    #[test]
    fn profile_mode_helpers() {
        assert!(!ProfileMode::Persistent.is_ephemeral());
        assert!(ProfileMode::Ephemeral.is_ephemeral());
        assert!(ProfileMode::Persistent.allows_durable_storage());
        assert!(!ProfileMode::Ephemeral.allows_durable_storage());
    }

    #[test]
    fn default_quota_is_valid_and_positive() {
        let config = QuotaConfig::default();
        config.validate().expect("defaults validate");
        assert!(config.per_partition_bytes > 0);
        assert!(config.total_bytes > config.per_partition_bytes);
        assert!(config.session_area_bytes > 0);
    }

    #[test]
    fn validate_rejects_zero_and_inverted_limits() {
        assert!(
            QuotaConfig::new(0, 100, 100).validate().is_err(),
            "zero per-partition must fail"
        );
        assert!(
            QuotaConfig::new(100, 0, 100).validate().is_err(),
            "zero total must fail"
        );
        assert!(
            QuotaConfig::new(100, 100, 0).validate().is_err(),
            "zero session area must fail"
        );
        assert!(
            QuotaConfig::new(200, 100, 100).validate().is_err(),
            "per-partition above total must fail"
        );
        QuotaConfig::new(100, 100, 100)
            .validate()
            .expect("equal limits are valid");
    }
}
