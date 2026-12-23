//! The browser-owned cookie store (M3-56, ADR 0046).
//!
//! One [`PersistentCookieStore`] per profile lives in the
//! browser process: renderers mediate every lookup and
//! store through the broker (see `broker.rs`), downloads
//! share the same store object directly, and agent
//! sessions get a separate memory-only instance so agent
//! and user cookies never mix. Persistent profiles
//! snapshot the jar to `cookies.bin` in the profile
//! directory on every accepted store batch (atomic
//! temp-file-plus-rename, the same pattern as history);
//! ephemeral profiles keep the jar in memory only.

use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use spiral_network::cookies::{CookieJar, CookieReject, RequestInfo};
use spiral_network::{CookieStore, SendContext, StorageKey};

/// The browser process's cookie store: a shared
/// [`CookieJar`] plus optional on-disk persistence.
pub struct PersistentCookieStore {
    jar: Arc<Mutex<CookieJar>>,
    path: Option<PathBuf>,
    /// Serialises snapshot writes: the host thread and a
    /// UI-thread download can store cookies concurrently,
    /// and one shared temp path without a lock would let
    /// them interleave into a corrupt or stale snapshot.
    save_lock: Mutex<()>,
}

impl PersistentCookieStore {
    /// Open the store at `path` (loaded if present;
    /// unreadable or corrupt snapshots are discarded with
    /// a warning and the jar starts empty, as history
    /// does). `None` is memory-only (ephemeral profiles
    /// and the agent store).
    #[must_use]
    pub fn open(path: Option<PathBuf>) -> Self {
        let mut jar = CookieJar::new();
        if let Some(path) = &path {
            match std::fs::read(path) {
                Ok(bytes) => match CookieJar::restore_snapshot(&bytes) {
                    Ok(restored) => jar = restored,
                    Err(err) => {
                        log::warn!("discarding unreadable cookie snapshot {path:?}: {err}");
                    }
                },
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(err) => log::warn!("cookie snapshot read failed {path:?}: {err}"),
            }
        }
        Self {
            jar: Arc::new(Mutex::new(jar)),
            path,
            save_lock: Mutex::new(()),
        }
    }

    /// Persist the current jar (no-op when memory-only).
    /// Failures are logged, never surfaced to the fetch
    /// that stored the cookies.
    fn save(&self) {
        let Some(path) = &self.path else {
            return;
        };
        let _guard = self
            .save_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let bytes = self
            .jar
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .snapshot();
        let tmp = path.with_extension("bin.tmp");
        let write_tmp = |bytes: &[u8]| -> std::io::Result<()> {
            std::fs::write(&tmp, bytes)?;
            // The snapshot holds session and HttpOnly
            // values: keep it owner-only regardless of the
            // process umask (round 2 suggestion).
            #[cfg(unix)]
            std::fs::set_permissions(&tmp, std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
            Ok(())
        };
        let result = write_tmp(&bytes).and_then(|()| std::fs::rename(&tmp, path));
        if let Err(err) = result {
            log::warn!("cookie snapshot write failed {path:?}: {err}");
        }
    }
}

impl CookieStore for PersistentCookieStore {
    fn cookie_header<'a>(
        &'a self,
        _url: &'a str,
        request: &'a RequestInfo,
        key: &'a StorageKey,
        context: SendContext,
        now: SystemTime,
    ) -> Pin<Box<dyn Future<Output = String> + Send + 'a>> {
        let jar = Arc::clone(&self.jar);
        Box::pin(async move {
            jar.lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .cookie_header(request, key, context, now)
        })
    }

    fn store_response_cookies<'a>(
        &'a self,
        _url: &'a str,
        headers: &'a [String],
        request: &'a RequestInfo,
        key: &'a StorageKey,
        now: SystemTime,
    ) -> Pin<Box<dyn Future<Output = Vec<CookieReject>> + Send + 'a>> {
        let jar = Arc::clone(&self.jar);
        Box::pin(async move {
            let rejected = {
                let mut jar = jar
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                jar.store_response_cookies(headers, request, key, now)
            };
            self.save();
            rejected
        })
    }

    fn len(&self) -> usize {
        self.jar
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len()
    }

    fn clear(&self) {
        self.jar
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
        self.save();
    }
}
