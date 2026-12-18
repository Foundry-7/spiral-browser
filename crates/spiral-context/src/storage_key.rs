//! Storage key and durable-storage policy — the per-origin storage
//! identity shared by every storage area.
//!
//! A [`StorageKey`] pairs an [`Origin`] with an optional top-level
//! site partition, following the Storage Standard's storage-key
//! model: first-party storage is keyed by origin alone, while
//! third-party storage (the origin embedded in a page on another
//! site) is additionally partitioned by the top-level site so the
//! same third-party origin cannot correlate its storage across
//! unrelated embedding sites.
//!
//! The top-level site is supplied by the navigation layer, which
//! owns registrable-domain computation (public suffix list) when it
//! lands; this type deliberately does not approximate eTLD+1 here,
//! because a wrong site computation would silently merge partitions
//! that must stay separate. Both `spiral-storage` (M2-09) and the
//! M2-10 cookie jar consume this key, so partitioned cookies and
//! partitioned web storage share one identity definition.
//!
//! [`StorageDurability`] is the durable-storage policy consumed by
//! the same two crates: it decides whether a partition's data may
//! outlive the session and whether quota eviction may reclaim it.

use std::fmt;

use crate::origin::Origin;

/// How long a storage partition's data may live, and whether quota
/// pressure may evict it.
///
/// - [`StorageDurability::Ephemeral`] — session-scoped only; the
///   data dies with its session and is never durable.
/// - [`StorageDurability::BestEffort`] — the default. Data may be
///   kept between sessions, but the storage engine may evict the
///   whole partition under quota pressure (least-recently-used
///   first), mirroring the Storage Standard's best-effort model.
/// - [`StorageDurability::Persistent`] — granted durable storage
///   (the `navigator.storage.persist()` outcome): exempt from
///   eviction, still subject to hard quota on new writes.
///
/// M2-10's cookie jar consumes the same policy: a cookie whose
/// expiry falls in a durable class is only written to the durable
/// store when the classification allows it.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Default, serde::Serialize, serde::Deserialize,
)]
pub enum StorageDurability {
    /// Dies with the session; never written to durable storage.
    Ephemeral,
    /// May persist between sessions; evictable under quota pressure.
    #[default]
    BestEffort,
    /// Granted durable storage; exempt from eviction.
    Persistent,
}

impl StorageDurability {
    /// Whether this classification may be written to durable
    /// storage at all. Only best-effort and persistent data may.
    #[must_use]
    pub fn allows_durable_storage(self) -> bool {
        matches!(self, Self::BestEffort | Self::Persistent)
    }

    /// Whether quota eviction may reclaim data classified this way.
    /// Persistent (granted) data is exempt; everything else is not.
    #[must_use]
    pub fn is_evictable(self) -> bool {
        !matches!(self, Self::Persistent)
    }

    /// Whether this classification requires session-scoped storage
    /// (it must never outlive the session that created it).
    #[must_use]
    pub fn is_session_scoped(self) -> bool {
        matches!(self, Self::Ephemeral)
    }
}

/// The storage identity of one partition: an origin, plus the
/// top-level site when the origin is embedded third-party.
///
/// Two storage keys are equal iff both the origin and the partition
/// match. First-party keys ([`StorageKey::first_party`]) carry no
/// partition and therefore never collide with partitioned ones,
/// even for the same origin — storage learned as a third party
/// under some top-level site is invisible to the same origin
/// visited top-level, and vice versa.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct StorageKey {
    origin: Origin,
    top_site: Option<Origin>,
}

impl StorageKey {
    /// The first-party key for an origin: no top-level partition.
    #[must_use]
    pub fn first_party(origin: Origin) -> Self {
        Self {
            origin,
            top_site: None,
        }
    }

    /// The third-party key for an origin embedded under the given
    /// top-level site. `top_site` is the embedding site's origin
    /// reduced to scheme + registrable domain by the navigation
    /// layer (the site-for-cookies input); callers must not pass a
    /// full embedding-page origin, or partitions would fragment per
    /// subdomain instead of per site.
    #[must_use]
    pub fn partitioned(origin: Origin, top_site: Origin) -> Self {
        Self {
            origin,
            top_site: Some(top_site),
        }
    }

    /// The origin whose storage this key scopes.
    #[must_use]
    pub fn origin(&self) -> &Origin {
        &self.origin
    }

    /// The top-level site partitioning this key, when the origin
    /// is embedded third-party.
    #[must_use]
    pub fn top_site(&self) -> Option<&Origin> {
        self.top_site.as_ref()
    }

    /// Whether this key is partitioned by a top-level site
    /// (third-party storage) rather than first-party.
    #[must_use]
    pub fn is_partitioned(&self) -> bool {
        self.top_site.is_some()
    }

    /// Serialise the key for storage-engine snapshots and logs:
    /// the origin serialisation alone for first-party keys, or
    /// `origin|top-site` for partitioned ones. Neither component
    /// serialisation can contain `|`, so the form round-trips
    /// through [`StorageKey::parse`].
    #[must_use]
    pub fn serialise(&self) -> String {
        match &self.top_site {
            Some(top) => format!("{}|{}", self.origin.serialise(), top.serialise()),
            None => self.origin.serialise(),
        }
    }

    /// Parse a serialised storage key (see [`StorageKey::serialise`]).
    /// Returns `None` on malformed input.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let mut parts = text.splitn(2, '|');
        let origin = Origin::parse(parts.next()?)?;
        let top_site = match parts.next() {
            Some(top) => {
                if parts.next().is_some() {
                    // splitn(2, …) yields at most two parts; this is
                    // unreachable, but reject rather than guess.
                    return None;
                }
                Some(Origin::parse(top)?)
            }
            None => None,
        };
        Some(Self { origin, top_site })
    }
}

impl fmt::Display for StorageKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.serialise())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn origin(url: &str) -> Origin {
        Origin::parse(url).expect("test origin parses")
    }

    #[test]
    fn first_party_key_carries_no_partition() {
        let key = StorageKey::first_party(origin("https://example.com/page"));
        assert_eq!(key.origin().host(), "example.com");
        assert!(key.top_site().is_none());
        assert!(!key.is_partitioned());
        assert_eq!(key.serialise(), "https://example.com");
    }

    #[test]
    fn partitioned_key_records_top_site() {
        let key = StorageKey::partitioned(
            origin("https://tracker.example.net/lib.js"),
            origin("https://news.example.org/"),
        );
        assert_eq!(key.origin().host(), "tracker.example.net");
        assert_eq!(
            key.top_site().map(Origin::serialise),
            Some("https://news.example.org".to_string())
        );
        assert!(key.is_partitioned());
        assert_eq!(
            key.serialise(),
            "https://tracker.example.net|https://news.example.org"
        );
    }

    #[test]
    fn partitions_do_not_collide() {
        let embedded = origin("https://tracker.example.net/");
        let first = StorageKey::first_party(embedded.clone());
        let under_news =
            StorageKey::partitioned(embedded.clone(), origin("https://news.example.org/"));
        let under_blog =
            StorageKey::partitioned(embedded.clone(), origin("https://blog.example.org/"));
        let under_news_again =
            StorageKey::partitioned(embedded, origin("https://news.example.org/other-page"));
        assert_ne!(first, under_news);
        assert_ne!(under_news, under_blog);
        assert_eq!(under_news, under_news_again);
    }

    #[test]
    fn serialise_round_trips_through_parse() {
        for key in [
            StorageKey::first_party(origin("http://localhost:8080/x")),
            StorageKey::partitioned(
                origin("https://tracker.example.net/"),
                origin("https://news.example.org:8443/"),
            ),
        ] {
            let reparsed = StorageKey::parse(&key.serialise()).expect("round trip");
            assert_eq!(key, reparsed);
        }
        assert!(StorageKey::parse("not an origin").is_none());
        assert!(StorageKey::parse("https://example.com|not an origin").is_none());
        assert!(StorageKey::parse("").is_none());
    }

    #[test]
    fn display_matches_serialise() {
        let key = StorageKey::partitioned(
            origin("https://tracker.example.net/"),
            origin("https://news.example.org/"),
        );
        assert_eq!(format!("{key}"), key.serialise());
    }

    #[test]
    fn durability_classification_helpers() {
        assert!(!StorageDurability::Ephemeral.allows_durable_storage());
        assert!(StorageDurability::BestEffort.allows_durable_storage());
        assert!(StorageDurability::Persistent.allows_durable_storage());

        assert!(StorageDurability::Ephemeral.is_evictable());
        assert!(StorageDurability::BestEffort.is_evictable());
        assert!(!StorageDurability::Persistent.is_evictable());

        assert!(StorageDurability::Ephemeral.is_session_scoped());
        assert!(!StorageDurability::BestEffort.is_session_scoped());
        assert!(!StorageDurability::Persistent.is_session_scoped());

        assert_eq!(StorageDurability::default(), StorageDurability::BestEffort);
    }
}
