//! Auto-update (M3-31, ADR 0051): signed manifests, staged
//! install, rollback — in the browser process only.
//!
//! Call path: the `spiral-browser` binary configures a source
//! ([`configure_update_source`], shown verbatim in
//! [`update_settings_view`]), checks it with an [`UpdateChecker`]
//! whose client is the egress-confined one (manifest and
//! artefact alike: a signed artefact from a loopback or private
//! address is still refused), verifies the Ed25519 signature
//! and expiry before staging anything, stages the verified
//! bundle without executing it, applies it on the next windowed
//! launch by swapping bundle directories, and keeps or rolls
//! back on the first-launch self-check. Updates are off until
//! the user configures a source; with no pinned release keys
//! compiled in, every check refuses (fail closed). Renderers
//! and agents have no API here: nothing in this module is
//! reachable from page content.

pub(crate) mod manifest;
pub(crate) mod staging;

pub use manifest::{production_pinned_keys, PinnedKey, UpdateVersion};

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use spiral_crypto::Crypto;
use spiral_net::DnsResolver;
use spiral_network::Client;
use thiserror::Error;

use manifest::{hex_encode, verify_manifest};

/// Largest manifest accepted, in bytes.
pub(crate) const MAX_MANIFEST_BYTES: u64 = 1024 * 1024;
/// Largest artefact archive accepted, in bytes.
pub(crate) const MAX_ARTEFACT_BYTES: u64 = 256 * 1024 * 1024;
/// Largest extracted bundle accepted, in bytes.
pub(crate) const MAX_EXTRACTED_BYTES: u64 = 1024 * 1024 * 1024;
/// First launches allowed to attempt the self-check before the
/// update is rolled back without one (crash-loop guard).
pub(crate) const MAX_FIRST_LAUNCH_ATTEMPTS: u32 = 3;
/// State file name inside the update directory.
const STATE_FILE_NAME: &str = "update-state.json";

/// Every way an update check, stage, apply or rollback can
/// refuse. Refusals are the product here: each one leaves the
/// installed build running and says why, in the settings view
/// and on stderr, rather than failing silently.
#[derive(Debug, Error)]
pub enum UpdateError {
    #[error("no update source is configured (updates are off)")]
    NotConfigured,
    #[error("no pinned release keys are compiled into this build; refusing all updates")]
    NoPinnedKeys,
    #[error("manifest signer {0:?} is not a pinned release key")]
    UnknownSigner(String),
    #[error("manifest signature does not verify")]
    BadSignature,
    #[error("manifest has expired")]
    Expired,
    #[error("manifest version {found} is not newer than the installed {installed} (downgrades and replays are refused)")]
    NotNewer { found: String, installed: String },
    #[error("invalid manifest: {0}")]
    InvalidManifest(String),
    #[error("invalid update source: {0}")]
    InvalidSource(String),
    #[error("pinned key problem: {0}")]
    BadKey(String),
    #[error("key rotation conflict: {0}")]
    RotationConflict(String),
    #[error("{0}")]
    TooLarge(String),
    #[error("artefact length mismatch: manifest says {expected} bytes, source sent {actual}")]
    ArtefactLength { expected: u64, actual: u64 },
    #[error("artefact digest mismatch: manifest says {expected}, bytes hash to {actual}")]
    DigestMismatch { expected: String, actual: String },
    #[error("network: {0}")]
    Network(String),
    #[error("update state is unreadable: {0}")]
    StateCorrupt(String),
    #[error("artefact extraction refused: {0}")]
    Extract(String),
    #[error("bundle swap refused: {0}")]
    Swap(String),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
}

/// One persisted successor key (a verified rotation).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct StoredKey {
    key_id: String,
    public_key_hex: String,
}

/// A verified bundle staged on disk, awaiting apply-on-restart.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct StagedInfo {
    version: String,
    bundle_path: String,
}

/// A swapped-in build awaiting its first-launch self-check,
/// with the previous build kept at `backup_path`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct PendingInfo {
    version: String,
    current_path: String,
    backup_path: String,
    attempts: u32,
}

/// The persisted update state (`update-state.json` in the
/// update directory). Loaded strictly: a corrupt file refuses
/// every operation rather than silently resetting trust
/// anchors (configured source, rotated keys, staged builds).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct UpdateState {
    #[serde(default)]
    source_url: Option<String>,
    #[serde(default)]
    rotated_keys: Vec<StoredKey>,
    #[serde(default)]
    last_outcome: Option<String>,
    #[serde(default)]
    staged: Option<StagedInfo>,
    #[serde(default)]
    pending: Option<PendingInfo>,
}

fn state_path(state_dir: &Path) -> PathBuf {
    state_dir.join(STATE_FILE_NAME)
}

/// Load the state file; a missing file is a fresh state, any
/// other failure (unreadable, malformed) refuses.
fn load_state(state_dir: &Path) -> Result<UpdateState, UpdateError> {
    match std::fs::read(state_path(state_dir)) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|err| {
            UpdateError::StateCorrupt(format!("{}: {err}", state_path(state_dir).display()))
        }),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(UpdateState::default()),
        Err(err) => Err(UpdateError::StateCorrupt(format!(
            "{}: {err}",
            state_path(state_dir).display()
        ))),
    }
}

/// Persist the state atomically (temp file, then rename in the
/// same directory), creating the update directory if needed.
fn save_state(state_dir: &Path, state: &UpdateState) -> Result<(), UpdateError> {
    std::fs::create_dir_all(state_dir)?;
    let tmp = state_dir.join(format!("{STATE_FILE_NAME}.tmp-{}", std::process::id()));
    let bytes = serde_json::to_vec_pretty(state)
        .map_err(|err| UpdateError::StateCorrupt(format!("cannot serialise state: {err}")))?;
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, state_path(state_dir))?;
    Ok(())
}

/// The effective pinned set: compiled-in keys extended by
/// persisted rotations. A rotated key contradicting a compiled
/// one (same id, different bytes) refuses — the state file may
/// only ever have been written by a verified rotation.
fn effective_pinned_keys(
    compiled: &[PinnedKey],
    state: &UpdateState,
) -> Result<Vec<PinnedKey>, UpdateError> {
    let mut keys = compiled.to_vec();
    for stored in &state.rotated_keys {
        let key = PinnedKey::from_hex(&stored.key_id, &stored.public_key_hex)
            .map_err(|err| UpdateError::StateCorrupt(format!("rotated key refused: {err}")))?;
        match keys.iter().find(|seen| seen.key_id == key.key_id) {
            Some(existing) if existing.public_key == key.public_key => {}
            Some(_) => {
                return Err(UpdateError::RotationConflict(format!(
                    "persisted rotation for {:?} contradicts the pinned key",
                    key.key_id
                )));
            }
            None => keys.push(key),
        }
    }
    Ok(keys)
}

/// What a check concluded. Refusals are `Err`s, never outcomes:
/// a caller can trust that `Staged` means "verified bytes are
/// on disk in the staging area, nothing executed".
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CheckOutcome {
    /// A newer verified bundle was downloaded, digest-checked,
    /// extracted and staged for apply-on-restart.
    Staged {
        version: UpdateVersion,
        bundle_path: PathBuf,
    },
    /// That exact version is already staged; nothing fetched.
    AlreadyStaged {
        version: UpdateVersion,
        bundle_path: PathBuf,
    },
    /// The signed manifest names the installed version.
    UpToDate { version: UpdateVersion },
}

/// The update checker: one confined client, one update
/// directory, the installed version, and the compiled-in
/// pinned keys.
pub struct UpdateChecker {
    client: Client<DnsResolver>,
    state_dir: PathBuf,
    installed: UpdateVersion,
    compiled_keys: Vec<PinnedKey>,
}

impl UpdateChecker {
    /// A checker with the production client: egress-confined
    /// (loopback/private/link-local refused per hop) and the
    /// release keys pinned into this build (possibly none, in
    /// which case every check refuses with
    /// [`UpdateError::NoPinnedKeys`]).
    pub fn new(state_dir: impl AsRef<Path>, installed: UpdateVersion) -> Result<Self, UpdateError> {
        let mut resolver = DnsResolver::new();
        resolver
            .init()
            .map_err(|err| UpdateError::Network(err.to_string()))?;
        let mut client = Client::new(resolver);
        client.confine_egress();
        Ok(Self {
            client,
            state_dir: state_dir.as_ref().to_path_buf(),
            installed,
            compiled_keys: production_pinned_keys()?,
        })
    }

    /// A checker over an explicit client and pinned set. Tests
    /// inject a loopback-allowing client and a test key; the
    /// production constructor above is the only other caller.
    #[must_use]
    pub fn with_client(
        client: Client<DnsResolver>,
        state_dir: impl AsRef<Path>,
        installed: UpdateVersion,
        compiled_keys: Vec<PinnedKey>,
    ) -> Self {
        Self {
            client,
            state_dir: state_dir.as_ref().to_path_buf(),
            installed,
            compiled_keys,
        }
    }

    /// Check the configured source once: fetch and authenticate
    /// the manifest, then — only for a valid, unexpired, newer
    /// manifest — fetch, digest-check and stage the artefact.
    /// Every outcome (including refusals) is recorded in the
    /// state file for the settings view.
    pub async fn check_and_stage(&mut self, now_unix: u64) -> Result<CheckOutcome, UpdateError> {
        let mut state = load_state(&self.state_dir)?;
        let result = self.check_inner(&mut state, now_unix).await;
        let outcome_text = match &result {
            Ok(outcome) => match outcome {
                CheckOutcome::Staged { version, .. } => {
                    format!("staged update {version} (applies on next launch)")
                }
                CheckOutcome::AlreadyStaged { version, .. } => {
                    format!("update {version} already staged")
                }
                CheckOutcome::UpToDate { version } => format!("up to date ({version})"),
            },
            Err(err) => format!("refused: {err}"),
        };
        state.last_outcome = Some(outcome_text);
        // NotConfigured has no state to record into yet (the
        // directory may not exist); persisting a fresh state on
        // that path would only invent an empty config. Every
        // other outcome is recorded, and a recording failure is
        // itself reported rather than swallowed.
        if matches!(result, Err(UpdateError::NotConfigured)) {
            return result;
        }
        match save_state(&self.state_dir, &state) {
            Ok(()) => result,
            Err(save_err) => Err(save_err),
        }
    }

    async fn check_inner(
        &mut self,
        state: &mut UpdateState,
        now_unix: u64,
    ) -> Result<CheckOutcome, UpdateError> {
        let Some(source_url) = state.source_url.clone() else {
            return Err(UpdateError::NotConfigured);
        };
        let pinned = effective_pinned_keys(&self.compiled_keys, state)?;
        if pinned.is_empty() {
            return Err(UpdateError::NoPinnedKeys);
        }
        let manifest_bytes =
            staging::fetch_capped(&self.client, &source_url, MAX_MANIFEST_BYTES, "manifest")
                .await?;
        let verified = verify_manifest(&manifest_bytes, &pinned, now_unix)?;
        // A verified rotation is an authenticated fact: persist
        // it even if staging this artefact later fails.
        if let Some(rotation) = &verified.rotation {
            state.rotated_keys.push(StoredKey {
                key_id: rotation.key_id.clone(),
                public_key_hex: hex_encode(&rotation.public_key),
            });
            save_state(&self.state_dir, state)?;
        }
        let version = verified.body.version()?;
        if version == self.installed {
            return Ok(CheckOutcome::UpToDate { version });
        }
        if version < self.installed {
            return Err(UpdateError::NotNewer {
                found: version.to_string(),
                installed: self.installed.to_string(),
            });
        }
        if let Some(staged) = &state.staged {
            if staged.version == version.to_string() {
                let bundle_path = PathBuf::from(&staged.bundle_path);
                if bundle_path.is_dir() {
                    return Ok(CheckOutcome::AlreadyStaged {
                        version,
                        bundle_path,
                    });
                }
                // The staged copy vanished outside our control;
                // fall through and stage it again.
                state.staged = None;
            }
        }
        let artefact = staging::fetch_capped(
            &self.client,
            &verified.body.artefact_url,
            MAX_ARTEFACT_BYTES,
            "artefact",
        )
        .await?;
        if artefact.len() as u64 != verified.body.artefact_len {
            return Err(UpdateError::ArtefactLength {
                expected: verified.body.artefact_len,
                actual: artefact.len() as u64,
            });
        }
        let actual_digest = Crypto::new().sha256_hex(&artefact);
        if actual_digest != verified.body.artefact_sha256.to_lowercase() {
            return Err(UpdateError::DigestMismatch {
                expected: verified.body.artefact_sha256.clone(),
                actual: actual_digest,
            });
        }
        let bundle_path = self.stage_artefact(&artefact, version)?;
        state.staged = Some(StagedInfo {
            version: version.to_string(),
            bundle_path: bundle_path.to_string_lossy().into_owned(),
        });
        Ok(CheckOutcome::Staged {
            version,
            bundle_path,
        })
    }

    /// Extract verified artefact bytes into the staging area
    /// and return the bundle path there. Extraction targets a
    /// fresh sibling directory that is renamed into place, so a
    /// crash mid-extraction never leaves a plausible bundle.
    fn stage_artefact(
        &self,
        artefact: &[u8],
        version: UpdateVersion,
    ) -> Result<PathBuf, UpdateError> {
        let staging_root = self.state_dir.join("staging");
        std::fs::create_dir_all(&staging_root)?;
        let tmp_root = staging_root.join(format!("staged-{version}.tmp-{}", std::process::id()));
        let bundle_tmp = staging::extract_bundle(artefact, &tmp_root)?;
        let top = bundle_tmp
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .ok_or_else(|| UpdateError::Extract("extracted bundle has no file name".to_string()))?;
        let final_root = staging_root.join(format!("staged-{version}"));
        if final_root.exists() {
            staging::remove_path(&final_root)?;
        }
        if let Err(err) = std::fs::rename(&tmp_root, &final_root) {
            let _ = staging::remove_path(&tmp_root);
            return Err(UpdateError::Io(err));
        }
        Ok(final_root.join(top))
    }
}

/// Configure (or replace) the update source: an absolute
/// http(s) URL with a host. This is the user's explicit
/// opt-in — until it is called, checks refuse with
/// [`UpdateError::NotConfigured`] and no network egress for
/// updates happens at all. Returns the canonicalised URL as
/// persisted (and shown in settings). Authenticity does not
/// depend on the transport: the manifest signature and the
/// artefact digest are verified before anything is staged;
/// the confined client still governs where fetches may go.
pub fn configure_update_source(
    state_dir: impl AsRef<Path>,
    source_url: &str,
) -> Result<String, UpdateError> {
    let parsed = spiral_core::Url::parse(source_url)
        .map_err(|err| UpdateError::InvalidSource(format!("{source_url:?}: {err}")))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(UpdateError::InvalidSource(format!(
            "{source_url:?} uses scheme {:?}, want http or https",
            parsed.scheme()
        )));
    }
    if parsed.host_str().is_none() {
        return Err(UpdateError::InvalidSource(format!(
            "{source_url:?} has no host"
        )));
    }
    let canonical = parsed.to_string();
    let state_dir = state_dir.as_ref();
    let mut state = load_state(state_dir)?;
    state.source_url = Some(canonical.clone());
    state.last_outcome = Some(format!("update source configured: {canonical}"));
    save_state(state_dir, &state)?;
    Ok(canonical)
}

/// The settings view over the persisted update state, mirroring
/// the agent settings surface: the configured source URL is
/// shown verbatim, the last check outcome is preserved, and a
/// corrupt state file is surfaced as `state_error` instead of
/// being hidden.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateSettingsView {
    /// Installed build version, as text.
    pub installed_version: String,
    /// The user-configured manifest URL, when one is set.
    pub source_url: Option<String>,
    /// Version staged and awaiting apply-on-restart, if any.
    pub staged_version: Option<String>,
    /// Version applied and awaiting its first-launch check.
    pub pending_version: Option<String>,
    /// Outcome of the last check/apply/rollback, verbatim.
    pub last_outcome: Option<String>,
    /// Why the state could not be read, when it could not.
    pub state_error: Option<String>,
}

/// Build the settings view for `state_dir` under `installed`.
#[must_use]
pub fn update_settings_view(state_dir: &Path, installed: &UpdateVersion) -> UpdateSettingsView {
    match load_state(state_dir) {
        Ok(state) => UpdateSettingsView {
            installed_version: installed.to_string(),
            source_url: state.source_url,
            staged_version: state.staged.map(|staged| staged.version),
            pending_version: state.pending.map(|pending| pending.version),
            last_outcome: state.last_outcome,
            state_error: None,
        },
        Err(err) => UpdateSettingsView {
            installed_version: installed.to_string(),
            source_url: None,
            staged_version: None,
            pending_version: None,
            last_outcome: None,
            state_error: Some(err.to_string()),
        },
    }
}

/// The `.app` bundle containing `exe`, if the executable runs
/// from one (`…/Spiral.app/Contents/MacOS/spiral-browser` →
/// `…/Spiral.app`). Development and CLI builds run from a
/// plain binary path and have no bundle to swap.
#[must_use]
pub fn current_app_bundle(exe: &Path) -> Option<PathBuf> {
    exe.ancestors()
        .find(|ancestor| {
            ancestor
                .file_name()
                .is_some_and(|name| name.to_string_lossy().ends_with(".app"))
        })
        .map(Path::to_path_buf)
}

/// What the startup preflight did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StartupOutcome {
    /// Nothing staged or pending; launch normally.
    NoPending,
    /// A build is staged but this executable is not in a bundle
    /// (development/CLI build); it stays staged.
    SkippedNotABundle,
    /// The staged bundle was swapped in; the next preflight in
    /// the new build decides keep-or-roll-back.
    Applied { version: UpdateVersion },
    /// First-launch self-check passed; the previous build was
    /// discarded.
    Committed { version: UpdateVersion },
    /// The self-check failed (or attempts ran out); the
    /// previous build is back in place.
    RolledBack {
        version: UpdateVersion,
        reason: String,
    },
}

/// Parse a version string out of our own state file; a bad one
/// means the file was tampered with or truncated.
fn state_version(text: &str) -> Result<UpdateVersion, UpdateError> {
    UpdateVersion::parse(text).map_err(|err| {
        UpdateError::StateCorrupt(format!("state version {text:?} is invalid: {err}"))
    })
}

/// The first-launch smoke check for a swapped-in build: the
/// running binary must report the applied version (checked by
/// the caller) and must still parse, lay out and paint a
/// document through the ordinary slice pipeline. No network,
/// no files.
fn first_launch_self_check() -> bool {
    match crate::slice::render_html_frame(
        "<html><head><title>Spiral</title></head><body><h1>Spiral</h1><p>ok</p></body></html>",
        "about:blank",
    ) {
        Ok(frame) => frame.width() > 0 && frame.height() > 0,
        Err(_) => false,
    }
}

/// Startup update handling, called by the binary before the
/// window opens (ADR 0051):
///
/// - a build applied on a previous launch gets its
///   first-launch self-check now: pass commits it (the kept
///   previous build is deleted), fail — or too many attempts —
///   swaps the previous build back (local rollback only; no
///   network fetch is involved, so rollback cannot downgrade);
/// - otherwise a staged build is swapped into the running
///   bundle's place for the *next* launch (apply-on-restart).
///
/// Outside a bundle (development builds) staging is left alone.
pub fn startup_update_preflight(
    state_dir: &Path,
    current_exe: &Path,
    installed: &UpdateVersion,
) -> Result<StartupOutcome, UpdateError> {
    let mut state = load_state(state_dir)?;
    if let Some(mut pending) = state.pending.clone() {
        pending.attempts += 1;
        state.pending = Some(pending.clone());
        // Persist the attempt before checking: a build that
        // crashes inside its first launch still spends an
        // attempt, so the cap terminates a crash loop.
        save_state(state_dir, &state)?;
        let version = state_version(&pending.version)?;
        let current = PathBuf::from(&pending.current_path);
        let backup = PathBuf::from(&pending.backup_path);
        let passed = pending.attempts <= MAX_FIRST_LAUNCH_ATTEMPTS
            && *installed == version
            && first_launch_self_check();
        if passed {
            staging::remove_path(&backup)?;
            state.pending = None;
            state.staged = None;
            state.last_outcome = Some(format!(
                "update {version} committed after its first-launch self-check"
            ));
            save_state(state_dir, &state)?;
            return Ok(StartupOutcome::Committed { version });
        }
        let reason = if pending.attempts > MAX_FIRST_LAUNCH_ATTEMPTS {
            format!("first-launch attempts exhausted ({})", pending.attempts)
        } else if *installed != version {
            format!("running build {installed} is not the applied build {version}")
        } else {
            "first-launch self-check failed".to_string()
        };
        if let Err(err) = staging::rollback_bundles(&current, &backup) {
            state.last_outcome = Some(format!("rollback of update {version} failed: {err}"));
            if let Err(save_err) = save_state(state_dir, &state) {
                log::warn!("update state save after failed rollback also failed: {save_err}");
            }
            return Err(err);
        }
        state.pending = None;
        state.staged = None;
        state.last_outcome = Some(format!("update {version} rolled back: {reason}"));
        save_state(state_dir, &state)?;
        return Ok(StartupOutcome::RolledBack { version, reason });
    }
    let Some(staged) = state.staged.clone() else {
        return Ok(StartupOutcome::NoPending);
    };
    let Some(bundle) = current_app_bundle(current_exe) else {
        return Ok(StartupOutcome::SkippedNotABundle);
    };
    let version = state_version(&staged.version)?;
    let staged_path = PathBuf::from(&staged.bundle_path);
    let backup = staging::sibling(&bundle, &format!("backup-{version}"));
    staging::swap_bundles(&bundle, &staged_path, &backup, &version.to_string())?;
    // If the swap copied (cross-filesystem), the staging copy
    // is now redundant; the swap itself already succeeded.
    if staged_path.exists() {
        if let Some(root) = staged_path.parent() {
            if let Err(err) = staging::remove_path(root) {
                log::warn!(
                    "applied update but staging copy {} cleanup failed: {err}",
                    root.display()
                );
            }
        }
    }
    state.pending = Some(PendingInfo {
        version: version.to_string(),
        current_path: bundle.to_string_lossy().into_owned(),
        backup_path: backup.to_string_lossy().into_owned(),
        attempts: 0,
    });
    state.staged = None;
    state.last_outcome = Some(format!(
        "update {version} applied; awaiting first-launch self-check"
    ));
    save_state(state_dir, &state)?;
    Ok(StartupOutcome::Applied { version })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "spiral-update-mod-test-{}-{tag}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    fn fake_bundle(path: &Path, marker: &[u8]) {
        std::fs::create_dir_all(path.join("Contents/MacOS")).expect("bundle dirs");
        std::fs::write(path.join("Contents/MacOS/spiral-browser"), marker).expect("marker");
    }

    fn marker_at(bundle: &Path) -> Vec<u8> {
        std::fs::read(bundle.join("Contents/MacOS/spiral-browser")).expect("marker")
    }

    fn version(text: &str) -> UpdateVersion {
        UpdateVersion::parse(text).expect("version")
    }

    /// Seed a state dir with a staged `0.2.0` bundle (`new`)
    /// and return (current bundle, exe path inside it).
    fn seeded_staged(root: &Path) -> (PathBuf, PathBuf) {
        let current = root.join("install").join("Spiral.app");
        fake_bundle(&current, b"old");
        let staged = root.join("staging").join("staged-0.2.0").join("Spiral.app");
        fake_bundle(&staged, b"new");
        let state = UpdateState {
            staged: Some(StagedInfo {
                version: "0.2.0".to_string(),
                bundle_path: staged.to_string_lossy().into_owned(),
            }),
            ..UpdateState::default()
        };
        save_state(root, &state).expect("seed state");
        let exe = current.join("Contents/MacOS/spiral-browser");
        (current, exe)
    }

    #[test]
    fn configure_validates_and_persists_the_source() {
        let dir = temp_dir("configure");
        let canonical = configure_update_source(&dir, "https://updates.example.org/manifest.json")
            .expect("configure");
        assert_eq!(canonical, "https://updates.example.org/manifest.json");
        let view = update_settings_view(&dir, &version("0.1.0"));
        assert_eq!(view.source_url.as_deref(), Some(canonical.as_str()));
        assert_eq!(view.installed_version, "0.1.0");
        assert_eq!(view.state_error, None);
        for bad in [
            "ftp://updates.example.org/manifest.json",
            "https://",
            "not a url",
            "",
            "//updates.example.org/manifest.json",
        ] {
            match configure_update_source(&dir, bad) {
                Err(UpdateError::InvalidSource(_)) => {}
                other => panic!("{bad:?}: expected InvalidSource, got {other:?}"),
            }
        }
        // The refused attempts did not replace the good source.
        let view = update_settings_view(&dir, &version("0.1.0"));
        assert_eq!(view.source_url.as_deref(), Some(canonical.as_str()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_state_surfaces_instead_of_resetting() {
        let dir = temp_dir("corrupt");
        std::fs::write(state_path(&dir), b"{\"source_url\": ").expect("corrupt state");
        let view = update_settings_view(&dir, &version("0.1.0"));
        assert!(
            view.state_error.is_some(),
            "corruption must surface: {view:?}"
        );
        assert_eq!(view.source_url, None);
        match configure_update_source(&dir, "https://updates.example.org/m.json") {
            Err(UpdateError::StateCorrupt(_)) => {}
            other => panic!("expected StateCorrupt, got {other:?}"),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn settings_view_of_a_fresh_dir_shows_updates_off() {
        let dir = temp_dir("fresh");
        let view = update_settings_view(&dir, &version("0.1.0"));
        assert_eq!(view.source_url, None);
        assert_eq!(view.staged_version, None);
        assert_eq!(view.pending_version, None);
        assert_eq!(view.last_outcome, None);
        assert_eq!(view.state_error, None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bundle_detection_finds_app_ancestors_only() {
        assert_eq!(
            current_app_bundle(Path::new(
                "/Applications/Spiral.app/Contents/MacOS/spiral-browser"
            )),
            Some(PathBuf::from("/Applications/Spiral.app"))
        );
        assert_eq!(
            current_app_bundle(Path::new("/home/user/bin/spiral-browser")),
            None
        );
        assert_eq!(
            current_app_bundle(Path::new("target/debug/spiral-browser")),
            None
        );
    }

    #[test]
    fn preflight_applies_then_commits_after_self_check() {
        let root = temp_dir("apply-commit");
        let (current, exe) = seeded_staged(&root);
        let applied = startup_update_preflight(&root, &exe, &version("0.1.0")).expect("apply");
        assert_eq!(
            applied,
            StartupOutcome::Applied {
                version: version("0.2.0")
            }
        );
        assert_eq!(marker_at(&current), b"new");
        let backup = staging::sibling(&current, "backup-0.2.0");
        assert_eq!(marker_at(&backup), b"old");

        let committed = startup_update_preflight(&root, &exe, &version("0.2.0")).expect("commit");
        assert_eq!(
            committed,
            StartupOutcome::Committed {
                version: version("0.2.0")
            }
        );
        assert_eq!(marker_at(&current), b"new");
        assert!(!backup.exists(), "previous build discarded after commit");
        let view = update_settings_view(&root, &version("0.2.0"));
        assert_eq!(view.pending_version, None);
        assert!(view.last_outcome.expect("outcome").contains("committed"));

        // Nothing left to do on later launches.
        assert_eq!(
            startup_update_preflight(&root, &exe, &version("0.2.0")).expect("idle"),
            StartupOutcome::NoPending
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn preflight_rolls_back_when_the_new_build_reports_wrong() {
        let root = temp_dir("apply-rollback");
        let (current, exe) = seeded_staged(&root);
        startup_update_preflight(&root, &exe, &version("0.1.0")).expect("apply");
        assert_eq!(marker_at(&current), b"new");
        let backup = staging::sibling(&current, "backup-0.2.0");

        let outcome =
            startup_update_preflight(&root, &exe, &version("0.1.0")).expect("rollback outcome");
        match outcome {
            StartupOutcome::RolledBack {
                version: applied,
                reason,
            } => {
                assert_eq!(applied, version("0.2.0"));
                assert!(reason.contains("not the applied build"), "{reason}");
            }
            other => panic!("expected RolledBack, got {other:?}"),
        }
        assert_eq!(
            marker_at(&current),
            b"old",
            "previous build restored in place"
        );
        assert!(!backup.exists());
        let view = update_settings_view(&root, &version("0.1.0"));
        assert!(view.last_outcome.expect("outcome").contains("rolled back"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn preflight_rolls_back_after_exhausted_attempts() {
        let root = temp_dir("apply-attempts");
        let (current, exe) = seeded_staged(&root);
        startup_update_preflight(&root, &exe, &version("0.1.0")).expect("apply");
        // Pretend three first launches already spent themselves
        // (e.g. the new build crashed inside its self-check).
        let mut state = load_state(&root).expect("state");
        state.pending.as_mut().expect("pending").attempts = MAX_FIRST_LAUNCH_ATTEMPTS;
        save_state(&root, &state).expect("save");
        match startup_update_preflight(&root, &exe, &version("0.2.0")) {
            Ok(StartupOutcome::RolledBack { reason, .. }) => {
                assert!(reason.contains("attempts exhausted"), "{reason}");
            }
            other => panic!("expected RolledBack, got {other:?}"),
        }
        assert_eq!(marker_at(&current), b"old");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn preflight_skips_apply_outside_a_bundle() {
        let root = temp_dir("apply-nobundle");
        let (current, _exe) = seeded_staged(&root);
        let plain_exe = root.join("bin").join("spiral-browser");
        let outcome = startup_update_preflight(&root, &plain_exe, &version("0.1.0")).expect("skip");
        assert_eq!(outcome, StartupOutcome::SkippedNotABundle);
        assert_eq!(marker_at(&current), b"old", "nothing swapped");
        let view = update_settings_view(&root, &version("0.1.0"));
        assert_eq!(
            view.staged_version.as_deref(),
            Some("0.2.0"),
            "still staged"
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
