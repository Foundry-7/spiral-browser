//! Errors returned by the storage engine.
//!
//! Each variant that corresponds to a DOM exception exposes its
//! spec name via [`StorageError::dom_exception_name`], so the
//! future Vortex bindings can raise the right JS error without
//! string-matching display text. Engine-construction failures
//! ([`StorageError::InvalidConfig`]) have no DOM name and return
//! `None` there.

/// All failures a storage operation can return.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum StorageError {
    /// A write would exceed the partition quota or the total
    /// quota, and eviction cannot free enough best-effort data.
    /// The failed write leaves prior data unchanged.
    #[error(
        "storage quota exceeded: requested {requested_bytes} bytes, quota {quota_bytes} bytes"
    )]
    QuotaExceeded {
        /// Bytes the operation needed (projected usage, or the
        /// projected total when eviction could not free enough).
        requested_bytes: u64,
        /// The quota that was exceeded.
        quota_bytes: u64,
    },

    /// Something already exists where creation was requested
    /// (IndexedDB object store, OPFS directory). DOM name:
    /// `ConstraintError`.
    #[error("constraint violation: {0}")]
    Constraint(String),

    /// The named database, store, file, or directory does not
    /// exist. DOM name: `NotFoundError`.
    #[error("not found: {0}")]
    NotFound(String),

    /// A database was opened at a lower version than its current
    /// version, or version 0 was requested. DOM name:
    /// `VersionError`.
    #[error("version error: {0}")]
    Version(String),

    /// The operation is not valid in the engine's current state:
    /// wrong session scoping for the profile, snapshot use under
    /// the ephemeral profile, or a directory/file kind mismatch.
    /// DOM name: `InvalidStateError`.
    #[error("invalid state: {0}")]
    InvalidState(String),

    /// A write was attempted through a path that only allows
    /// reads. DOM name: `ReadOnlyError`.
    #[error("read-only: {0}")]
    ReadOnly(String),

    /// A key or value is not valid for the area (non-finite
    /// IndexedDB key, a path escaping the OPFS root). DOM name:
    /// `DataError`.
    #[error("data error: {0}")]
    Data(String),

    /// The quota configuration passed to the engine is invalid.
    /// Construction-time only; no DOM name.
    #[error("invalid storage configuration: {0}")]
    InvalidConfig(String),
}

impl StorageError {
    /// The DOM exception name for this error, for the variants
    /// that arise from a script-visible operation. Returns `None`
    /// for [`StorageError::InvalidConfig`], which only occurs when
    /// constructing an engine, before any script can run.
    #[must_use]
    pub fn dom_exception_name(&self) -> Option<&'static str> {
        Some(match self {
            Self::QuotaExceeded { .. } => "QuotaExceededError",
            Self::Constraint(_) => "ConstraintError",
            Self::NotFound(_) => "NotFoundError",
            Self::Version(_) => "VersionError",
            Self::InvalidState(_) => "InvalidStateError",
            Self::ReadOnly(_) => "ReadOnlyError",
            Self::Data(_) => "DataError",
            Self::InvalidConfig(_) => return None,
        })
    }
}

/// Result alias for storage operations.
pub type Result<T> = std::result::Result<T, StorageError>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dom_names_follow_the_specs() {
        assert_eq!(
            StorageError::QuotaExceeded {
                requested_bytes: 10,
                quota_bytes: 5
            }
            .dom_exception_name(),
            Some("QuotaExceededError")
        );
        assert_eq!(
            StorageError::Constraint("dup".into()).dom_exception_name(),
            Some("ConstraintError")
        );
        assert_eq!(
            StorageError::NotFound("db".into()).dom_exception_name(),
            Some("NotFoundError")
        );
        assert_eq!(
            StorageError::Version("old".into()).dom_exception_name(),
            Some("VersionError")
        );
        assert_eq!(
            StorageError::InvalidState("scope".into()).dom_exception_name(),
            Some("InvalidStateError")
        );
        assert_eq!(
            StorageError::ReadOnly("tx".into()).dom_exception_name(),
            Some("ReadOnlyError")
        );
        assert_eq!(
            StorageError::Data("key".into()).dom_exception_name(),
            Some("DataError")
        );
        assert_eq!(
            StorageError::InvalidConfig("zero".into()).dom_exception_name(),
            None
        );
    }

    #[test]
    fn quota_display_carries_both_numbers() {
        let err = StorageError::QuotaExceeded {
            requested_bytes: 123,
            quota_bytes: 100,
        };
        let text = err.to_string();
        assert!(text.contains("123"), "missing requested in {text}");
        assert!(text.contains("100"), "missing quota in {text}");
    }
}
