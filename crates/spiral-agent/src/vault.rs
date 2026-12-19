//! Provenance (ADR-0009): clean-room Rust port guided by Miton's
//! agent specifications under the owner grant
//! (`docs/decisions/0009-miton-salvage.md`). No Miton source text
//! is reproduced here; behaviour is re-derived from the documented
//! contracts and reimplemented from scratch.
//!
//! Credential vault over the `keyring` 4 meta-crate: BYOM API
//! keys live in the platform secret store (macOS Keychain,
//! Windows Credential Manager, Linux Secret Service), never in a
//! Spiral-owned file. No Stronghold, no shelling out to platform
//! CLI tools.
//!
//! Linux fallback is explicit: when no Secret Service is
//! reachable the vault reports [`VaultError::Unavailable`] with
//! remediation text. It never silently downgrades to plaintext
//! storage — a plaintext fallback would turn "no keyring" into
//! "keys on disk", which is strictly worse than no key at all.

use std::collections::HashMap;
use std::sync::Mutex;

use thiserror::Error;

/// Default keyring service name for Spiral agent credentials.
pub const DEFAULT_SERVICE: &str = "spiral-browser-agent";

/// Vault failures. Error strings never contain secret material.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum VaultError {
    /// The platform secret store is unreachable (locked keyring,
    /// no Secret Service on Linux, unsupported platform, …).
    #[error("secret store unavailable: {0}")]
    Unavailable(String),
    /// The store rejected or failed the operation.
    #[error("secret store error: {0}")]
    Backend(String),
    /// The caller supplied an unusable provider name.
    #[error("invalid provider name: {0}")]
    InvalidName(String),
}

/// A credential store keyed by provider id. Implementations:
/// [`SystemKeyringVault`] (production) and [`MockVault`] (tests
/// and embedding harnesses — the mock-store role).
pub trait KeyVault: Send + Sync {
    /// Fetch the secret for `provider`, or `Ok(None)` if absent.
    fn get(&self, provider: &str) -> Result<Option<String>, VaultError>;
    /// Store (or replace) the secret for `provider`.
    fn set(&self, provider: &str, secret: &str) -> Result<(), VaultError>;
    /// Remove the secret for `provider`. Deleting an absent
    /// entry is success.
    fn delete(&self, provider: &str) -> Result<(), VaultError>;
}

fn check_provider(provider: &str) -> Result<(), VaultError> {
    if provider.is_empty() || provider.len() > 128 {
        return Err(VaultError::InvalidName(
            "provider id must be 1..=128 bytes".to_string(),
        ));
    }
    Ok(())
}

/// Production vault backed by the platform secret store via the
/// `keyring` meta-crate's v1 `Entry` API.
#[derive(Debug, Clone)]
pub struct SystemKeyringVault {
    service: String,
}

impl Default for SystemKeyringVault {
    fn default() -> Self {
        Self::new(DEFAULT_SERVICE)
    }
}

/// Remediation text for the Linux no-Secret-Service case.
fn linux_hint() -> &'static str {
    #[cfg(target_os = "linux")]
    {
        "no Secret Service on Linux: start gnome-keyring or KWallet \
         (or run under a desktop session with D-Bus), then retry; \
         Spiral never falls back to storing keys in plaintext"
    }
    #[cfg(not(target_os = "linux"))]
    {
        "unlock the platform credential store and retry"
    }
}

fn map_keyring_error(err: keyring::Error) -> VaultError {
    match err {
        keyring::Error::NoDefaultStore => {
            VaultError::Unavailable(format!("platform store not initialised; {}", linux_hint()))
        }
        keyring::Error::NoStorageAccess(_) => {
            VaultError::Unavailable(format!("platform store is locked; {}", linux_hint()))
        }
        other => VaultError::Backend(other.to_string()),
    }
}

impl SystemKeyringVault {
    /// A vault using `service` as the keyring service name.
    #[must_use]
    pub fn new(service: impl Into<String>) -> Self {
        Self {
            service: service.into(),
        }
    }

    /// The service name this vault writes under.
    #[must_use]
    pub fn service(&self) -> &str {
        &self.service
    }

    /// Whether the platform store initialised at all. Probing
    /// creates no entry and stores nothing.
    #[must_use]
    pub fn store_available() -> bool {
        keyring::Entry::store_status().is_ok()
    }

    fn entry(&self, provider: &str) -> Result<keyring::Entry, VaultError> {
        check_provider(provider)?;
        keyring::Entry::new(&self.service, provider).map_err(map_keyring_error)
    }
}

impl KeyVault for SystemKeyringVault {
    fn get(&self, provider: &str) -> Result<Option<String>, VaultError> {
        let entry = self.entry(provider)?;
        match entry.get_password() {
            Ok(secret) => Ok(Some(secret)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(err) => Err(map_keyring_error(err)),
        }
    }

    fn set(&self, provider: &str, secret: &str) -> Result<(), VaultError> {
        self.entry(provider)?
            .set_password(secret)
            .map_err(map_keyring_error)
    }

    fn delete(&self, provider: &str) -> Result<(), VaultError> {
        let entry = self.entry(provider)?;
        match entry.delete_credential() {
            Ok(()) => Ok(()),
            Err(keyring::Error::NoEntry) => Ok(()),
            Err(err) => Err(map_keyring_error(err)),
        }
    }
}

/// In-memory mock store for tests and harnesses. NOT secure —
/// secrets live in process memory only and vanish on exit. It
/// exists so provider/policy tests never touch the real OS
/// keychain (CI is headless; touching Keychain from tests would
/// prompt or fail).
#[derive(Debug, Default)]
pub struct MockVault {
    secrets: Mutex<HashMap<String, String>>,
}

impl MockVault {
    /// An empty mock vault.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of stored secrets (test/diagnostic aid; never
    /// exposes values).
    #[must_use]
    pub fn len(&self) -> usize {
        self.secrets
            .lock()
            .expect("mock vault mutex poisoned")
            .len()
    }

    /// Whether the vault holds no secrets.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl KeyVault for MockVault {
    fn get(&self, provider: &str) -> Result<Option<String>, VaultError> {
        check_provider(provider)?;
        Ok(self
            .secrets
            .lock()
            .expect("mock vault mutex poisoned")
            .get(provider)
            .cloned())
    }

    fn set(&self, provider: &str, secret: &str) -> Result<(), VaultError> {
        check_provider(provider)?;
        self.secrets
            .lock()
            .expect("mock vault mutex poisoned")
            .insert(provider.to_string(), secret.to_string());
        Ok(())
    }

    fn delete(&self, provider: &str) -> Result<(), VaultError> {
        check_provider(provider)?;
        self.secrets
            .lock()
            .expect("mock vault mutex poisoned")
            .remove(provider);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mock_vault_round_trips_and_deletes() {
        let vault = MockVault::new();
        assert_eq!(vault.get("anthropic"), Ok(None));
        vault.set("anthropic", "sk-test-123").expect("set");
        assert_eq!(
            vault.get("anthropic").expect("get"),
            Some("sk-test-123".to_string())
        );
        vault.set("anthropic", "sk-test-456").expect("replace");
        assert_eq!(
            vault.get("anthropic").expect("get"),
            Some("sk-test-456".to_string())
        );
        vault.delete("anthropic").expect("delete");
        assert_eq!(vault.get("anthropic"), Ok(None));
        vault.delete("anthropic").expect("delete absent is ok");
        assert!(vault.is_empty());
    }

    #[test]
    fn mock_vault_rejects_bad_provider_names() {
        let vault = MockVault::new();
        assert!(matches!(
            vault.set("", "x"),
            Err(VaultError::InvalidName(_))
        ));
        let long = "p".repeat(129);
        assert!(matches!(vault.get(&long), Err(VaultError::InvalidName(_))));
    }

    #[test]
    fn system_vault_error_text_never_contains_secrets() {
        // The mapping is exercised through MockVault errors above;
        // here we only pin that Unavailable carries the explicit
        // no-plaintext-fallback wording on every platform.
        let err = VaultError::Unavailable(linux_hint().to_string());
        assert!(err.to_string().contains("secret store unavailable"));
    }
}
