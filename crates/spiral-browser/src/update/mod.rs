//! Auto-update (M3-31, ADR 0051): signed manifests, staged
//! install, rollback — in the browser process only.
//!
//! Call path: the `spiral-browser` binary configures a source
//! ([`configure_update_source`], shown verbatim in
//! [`update_settings_view`]), checks it with an [`UpdateChecker`]
//! whose client is the egress-confined one (manifest and
//! artefact alike: a signed artefact from a loopback or private
//! address is still refused), verifies the Ed25519 signature
//! and expiry through the `spiral-crypto` facade before staging
//! anything, streams the artefact to disk while hashing it
//! incrementally, stages the verified bundle without executing
//! it, applies it on the next windowed launch by swapping bundle
//! directories, and keeps or rolls back on the first-launch
//! self-check. Updates are off until the user configures a
//! source; with no pinned release keys compiled in, every check
//! refuses (fail closed). Renderers and agents have no API here:
//! nothing in this module is reachable from page content.

pub(crate) mod manifest;
pub(crate) mod staging;

pub use manifest::{production_pinned_keys, PinnedKey, UpdateVersion};

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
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

/// One persisted successor key (a verified rotation). The
/// signed manifest that carried the rotation is persisted as
/// evidence and re-verified against the compiled-in keys on
/// every load: the state file alone can never mint trust in a
/// new signer (ADR 0051).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct StoredKey {
    key_id: String,
    public_key_hex: String,
    /// The full signed manifest JSON that introduced this key.
    evidence: String,
}

/// A verified bundle staged on disk, awaiting apply-on-restart.
/// `manifest` is the full signed manifest that authorised the
/// artefact; the startup preflight re-verifies its signature
/// and digest before swapping anything. `artefact_path` is the
/// derived location of the verified artefact archive, kept so
/// the preflight can re-hash and freshly re-extract it instead
/// of trusting the already-extracted tree.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct StagedInfo {
    version: String,
    bundle_path: String,
    artefact_path: String,
    artefact_sha256: String,
    manifest: String,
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
/// persisted rotations whose signed evidence re-verifies,
/// chained from a signer already in the set, on every load.
/// A forged or evidence-free entry refuses the whole set — the
/// state file is never authoritative for trust. A rotated key
/// contradicting a compiled one (same id, different bytes)
/// also refuses.
fn effective_pinned_keys(
    compiled: &[PinnedKey],
    state: &UpdateState,
) -> Result<Vec<PinnedKey>, UpdateError> {
    let mut keys = compiled.to_vec();
    for stored in &state.rotated_keys {
        let key = PinnedKey::from_hex(&stored.key_id, &stored.public_key_hex)
            .map_err(|err| UpdateError::StateCorrupt(format!("rotated key refused: {err}")))?;
        if stored.evidence.is_empty() || stored.evidence.len() as u64 > MAX_MANIFEST_BYTES {
            return Err(UpdateError::StateCorrupt(format!(
                "persisted rotation for {:?} carries no usable signed evidence; refusing to trust it",
                key.key_id
            )));
        }
        // Re-verify the rotation evidence against the keys
        // trusted so far, in stored order, so each rotation
        // must chain from a compiled-in key (or a previously
        // verified successor). Expiry is ignored here (now=0):
        // this is historic proof of a past signed statement,
        // not a fresh artefact authorisation.
        let verified = verify_manifest(stored.evidence.as_bytes(), &keys, 0).map_err(|err| {
            UpdateError::StateCorrupt(format!(
                "persisted rotation for {:?} evidence refused: {err}",
                key.key_id
            ))
        })?;
        let rotation = verified.body.rotate_to.as_ref().ok_or_else(|| {
            UpdateError::StateCorrupt(format!(
                "persisted rotation for {:?} evidence carries no rotation statement",
                key.key_id
            ))
        })?;
        let evidenced =
            PinnedKey::from_hex(&rotation.key_id, &rotation.public_key_hex).map_err(|err| {
                UpdateError::StateCorrupt(format!(
                    "persisted rotation for {:?} evidence is malformed: {err}",
                    key.key_id
                ))
            })?;
        if evidenced != key {
            return Err(UpdateError::StateCorrupt(format!(
                "persisted rotation for {:?} does not match its signed evidence",
                key.key_id
            )));
        }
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

/// The derived extraction root for a staged version:
/// `<state_dir>/staging/staged-<version>`.
fn expected_staging_root(state_dir: &Path, version: &UpdateVersion) -> PathBuf {
    state_dir.join("staging").join(format!("staged-{version}"))
}

/// The derived artefact archive path for a staged version:
/// `<state_dir>/staging/staged-<version>.artefact.tar.gz`.
fn expected_artefact_path(state_dir: &Path, version: &UpdateVersion) -> PathBuf {
    state_dir
        .join("staging")
        .join(format!("staged-{version}.artefact.tar.gz"))
}

/// The derived backup sibling for an applied version.
fn expected_backup_path(bundle: &Path, version: &UpdateVersion) -> PathBuf {
    staging::sibling(bundle, &format!("backup-{version}"))
}

/// Path equality that also holds when one side traverses a
/// symlink (`/tmp` on macOS): canonicalise both when they
/// exist, fall back to literal equality otherwise.
fn path_matches(stored: &Path, expected: &Path) -> bool {
    match (
        std::fs::canonicalize(stored),
        std::fs::canonicalize(expected),
    ) {
        (Ok(stored), Ok(expected)) => stored == expected,
        _ => stored == expected,
    }
}

/// Refuse a symlink at `path` itself (components above the
/// staging area are the profile layout's business; the entries
/// this module created must never be links).
fn ensure_not_symlink(path: &Path) -> Result<(), UpdateError> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => Err(UpdateError::Swap(format!(
            "path {} is a symlink; refusing to follow it",
            path.display()
        ))),
        Ok(_) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(UpdateError::Io(err)),
    }
}

/// Remove the derived staging root and artefact for `version`
/// (never a state-supplied path), warning on failure rather
/// than failing a check that already staged successfully.
fn cleanup_staging_for_version(state_dir: &Path, version: &UpdateVersion) {
    for path in [
        expected_staging_root(state_dir, version),
        expected_artefact_path(state_dir, version),
    ] {
        if let Err(err) = staging::remove_path(&path) {
            log::warn!("removing old staging {} failed: {err}", path.display());
        }
    }
}

/// Remove a streamed artefact download that failed verification,
/// warning if cleanup itself fails so the primary refusal stands.
fn cleanup_refused_download(path: &Path) {
    if let Err(err) = staging::remove_path(path) {
        log::warn!(
            "removing refused artefact download {} failed: {err}",
            path.display()
        );
    }
}

/// Whether a stored staged entry names the derived staging
/// bundle and artefact for `version`, both present as real
/// (non-symlink) files. Anything else is treated as absent so
/// the caller re-stages instead of trusting the entry.
fn stored_staged_bundle_path(
    state_dir: &Path,
    staged: &StagedInfo,
    version: &UpdateVersion,
) -> Option<PathBuf> {
    let root = expected_staging_root(state_dir, version);
    let bundle = PathBuf::from(&staged.bundle_path);
    let bundle_name = bundle.file_name()?;
    if !bundle_name.to_string_lossy().ends_with(".app") {
        return None;
    }
    if !path_matches(bundle.parent()?, &root) {
        return None;
    }
    if !path_matches(
        Path::new(&staged.artefact_path),
        &expected_artefact_path(state_dir, version),
    ) {
        return None;
    }
    if ensure_not_symlink(&bundle).is_err() || ensure_not_symlink(&root).is_err() {
        return None;
    }
    if ensure_not_symlink(&expected_artefact_path(state_dir, version)).is_err() {
        return None;
    }
    if !bundle.is_dir() || !expected_artefact_path(state_dir, version).is_file() {
        return None;
    }
    Some(bundle)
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
        // other outcome is recorded. A recording failure is
        // secondary: it is logged at warn and the primary
        // result is returned unchanged, never replaced by the
        // save error.
        if matches!(result, Err(UpdateError::NotConfigured)) {
            return result;
        }
        match save_state(&self.state_dir, &state) {
            Ok(()) => result,
            Err(save_err) => {
                log::warn!(
                    "failed to record update check outcome in {}: {save_err}; returning the primary result",
                    state_path(&self.state_dir).display()
                );
                result
            }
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
        // it (with the signed manifest as evidence) even if
        // staging this artefact later fails. A failure to
        // persist it immediately is logged and staging
        // continues; the outcome recording in `check_and_stage`
        // retries the save with the primary result preserved.
        if let Some(rotation) = &verified.rotation {
            let evidence = String::from_utf8(manifest_bytes.clone()).map_err(|_| {
                UpdateError::InvalidManifest("verified manifest is not utf-8".to_string())
            })?;
            state.rotated_keys.push(StoredKey {
                key_id: rotation.key_id.clone(),
                public_key_hex: hex_encode(&rotation.public_key),
                evidence,
            });
            if let Err(err) = save_state(&self.state_dir, state) {
                log::warn!("failed to persist verified key rotation immediately: {err}");
            }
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
        if let Some(staged) = state.staged.clone() {
            if staged.version == version.to_string()
                && staged
                    .artefact_sha256
                    .eq_ignore_ascii_case(&verified.body.artefact_sha256)
            {
                if let Some(bundle_path) =
                    stored_staged_bundle_path(&self.state_dir, &staged, &version)
                {
                    return Ok(CheckOutcome::AlreadyStaged {
                        version,
                        bundle_path,
                    });
                }
                // The staged copy vanished or no longer matches
                // the derived paths; fall through and stage it
                // again.
                state.staged = None;
            }
        }
        let downloaded_artefact = self.state_dir.join(format!(
            "staged-{version}.artefact.download.tmp-{}",
            std::process::id()
        ));
        let fetched = staging::fetch_capped_to_file(
            &self.client,
            &verified.body.artefact_url,
            &downloaded_artefact,
            MAX_ARTEFACT_BYTES,
            "artefact",
        )
        .await?;
        if fetched.bytes != verified.body.artefact_len {
            cleanup_refused_download(&downloaded_artefact);
            return Err(UpdateError::ArtefactLength {
                expected: verified.body.artefact_len,
                actual: fetched.bytes,
            });
        }
        let actual_digest = hex_encode(&fetched.sha256);
        if actual_digest != verified.body.artefact_sha256.to_lowercase() {
            cleanup_refused_download(&downloaded_artefact);
            return Err(UpdateError::DigestMismatch {
                expected: verified.body.artefact_sha256.clone(),
                actual: actual_digest,
            });
        }
        let previous_staged = state.staged.clone();
        let staged_info = self.stage_artefact(
            &downloaded_artefact,
            &manifest_bytes,
            &verified.body.artefact_sha256,
            version,
        )?;
        let bundle_path = PathBuf::from(&staged_info.bundle_path);
        if let Some(previous) = &previous_staged {
            if previous.version != staged_info.version {
                // Staging a different version supersedes the old
                // entry; remove the old derived staging so it
                // does not linger. Derived paths only, never
                // the stored path.
                if let Ok(old_version) = UpdateVersion::parse(&previous.version) {
                    cleanup_staging_for_version(&self.state_dir, &old_version);
                } else {
                    log::warn!(
                        "previous staged version {:?} is unparsable; leaving its staging in place",
                        previous.version
                    );
                }
            }
        }
        state.staged = Some(staged_info);
        Ok(CheckOutcome::Staged {
            version,
            bundle_path,
        })
    }

    /// Extract the verified artefact file into the staging area,
    /// keep the artefact archive itself beside it (so the
    /// preflight can re-hash and freshly re-extract it), and
    /// return the staged record. Extraction reads the archive
    /// from disk and targets a fresh sibling directory that is
    /// renamed into place, so a crash mid-extraction never
    /// leaves a plausible bundle. A failure removes the
    /// downloaded temp archive.
    fn stage_artefact(
        &self,
        downloaded_artefact: &Path,
        manifest_bytes: &[u8],
        artefact_sha256: &str,
        version: UpdateVersion,
    ) -> Result<StagedInfo, UpdateError> {
        let result = (|| -> Result<StagedInfo, UpdateError> {
            let staging_root = self.state_dir.join("staging");
            std::fs::create_dir_all(&staging_root)?;
            let tmp_root =
                staging_root.join(format!("staged-{version}.tmp-{}", std::process::id()));
            let bundle_tmp = staging::extract_bundle_file(downloaded_artefact, &tmp_root)?;
            let top = bundle_tmp
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .ok_or_else(|| {
                    UpdateError::Extract("extracted bundle has no file name".to_string())
                })?;
            let manifest = String::from_utf8(manifest_bytes.to_vec()).map_err(|_| {
                UpdateError::InvalidManifest("verified manifest is not utf-8".to_string())
            })?;
            // Publish the artefact archive before the extracted
            // tree, so a visible staged record never points at a
            // missing archive.
            let artefact_path = expected_artefact_path(&self.state_dir, &version);
            if let Err(err) = std::fs::rename(downloaded_artefact, &artefact_path) {
                if let Err(cleanup_err) = staging::remove_path(&tmp_root) {
                    log::warn!(
                        "removing failed staging {} failed: {cleanup_err}",
                        tmp_root.display()
                    );
                }
                return Err(UpdateError::Io(err));
            }
            let final_root = expected_staging_root(&self.state_dir, &version);
            if final_root.exists() {
                staging::remove_path(&final_root)?;
            }
            if let Err(err) = std::fs::rename(&tmp_root, &final_root) {
                if let Err(cleanup_err) = staging::remove_path(&tmp_root) {
                    log::warn!(
                        "removing failed staging {} failed: {cleanup_err}",
                        tmp_root.display()
                    );
                }
                return Err(UpdateError::Io(err));
            }
            let bundle_path = final_root.join(&top);
            Ok(StagedInfo {
                version: version.to_string(),
                bundle_path: bundle_path.to_string_lossy().into_owned(),
                artefact_path: artefact_path.to_string_lossy().into_owned(),
                artefact_sha256: artefact_sha256.to_lowercase(),
                manifest,
            })
        })();
        if result.is_err() {
            cleanup_refused_download(downloaded_artefact);
        }
        result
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

/// Refuse a staged entry without touching any path it names:
/// clear the entry, record why, and return the refusal. A
/// failure to record is logged at warn; the refusal stands.
fn refuse_staged(
    state_dir: &Path,
    state: &mut UpdateState,
    err: UpdateError,
) -> Result<StartupOutcome, UpdateError> {
    state.staged = None;
    state.last_outcome = Some(format!("refused staged update: {err}"));
    if let Err(save_err) = save_state(state_dir, state) {
        log::warn!("recording refused staged update also failed: {save_err}");
    }
    Err(err)
}

/// Refuse a pending entry without touching any path it names.
fn refuse_pending(
    state_dir: &Path,
    state: &mut UpdateState,
    err: UpdateError,
) -> Result<StartupOutcome, UpdateError> {
    state.pending = None;
    state.last_outcome = Some(format!("refused pending update: {err}"));
    if let Err(save_err) = save_state(state_dir, state) {
        log::warn!("recording refused pending update also failed: {save_err}");
    }
    Err(err)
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
/// The state file is never authoritative here: pending paths
/// must equal the paths derived from the running bundle, and
/// staged paths must equal the derived staging locations.
/// Before a swap, the stored signed manifest is re-verified
/// against `compiled_keys` (extended by re-verified rotation
/// evidence) at `now_unix`, the kept artefact archive is
/// re-hashed against its digest, and the bundle swapped in is
/// freshly extracted from that archive — never the
/// already-extracted tree a tampered profile could replace.
///
/// Outside a bundle (development builds) staging is left alone.
pub fn startup_update_preflight(
    state_dir: &Path,
    current_exe: &Path,
    installed: &UpdateVersion,
    compiled_keys: &[PinnedKey],
    now_unix: u64,
) -> Result<StartupOutcome, UpdateError> {
    let mut state = load_state(state_dir)?;
    if let Some(mut pending) = state.pending.clone() {
        let version = match state_version(&pending.version) {
            Ok(version) => version,
            Err(err) => return refuse_pending(state_dir, &mut state, err),
        };
        let Some(bundle) = current_app_bundle(current_exe) else {
            return refuse_pending(
                state_dir,
                &mut state,
                UpdateError::Swap(
                    "pending update but the running executable is not in a bundle".to_string(),
                ),
            );
        };
        let backup = expected_backup_path(&bundle, &version);
        if !path_matches(Path::new(&pending.current_path), &bundle)
            || !path_matches(Path::new(&pending.backup_path), &backup)
        {
            return refuse_pending(
                state_dir,
                &mut state,
                UpdateError::StateCorrupt(format!(
                    "pending update paths do not match the running bundle; refusing to touch {} or {}",
                    pending.current_path, pending.backup_path
                )),
            );
        }
        if let Err(err) = ensure_not_symlink(&backup) {
            return refuse_pending(state_dir, &mut state, err);
        }
        let current = bundle.clone();
        pending.attempts += 1;
        state.pending = Some(pending.clone());
        // Persist the attempt before checking: a build that
        // crashes inside its first launch still spends an
        // attempt, so the cap terminates a crash loop.
        save_state(state_dir, &state)?;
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
    let version = match state_version(&staged.version) {
        Ok(version) => version,
        Err(err) => return refuse_staged(state_dir, &mut state, err),
    };
    // Derived paths only: the stored bundle must sit directly
    // in the derived staging root for this version, and the
    // stored artefact must be the derived archive path.
    let staging_root = expected_staging_root(state_dir, &version);
    let artefact_path = expected_artefact_path(state_dir, &version);
    let stored_bundle = PathBuf::from(&staged.bundle_path);
    let Some(bundle_name) = stored_bundle
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
    else {
        return refuse_staged(
            state_dir,
            &mut state,
            UpdateError::StateCorrupt("staged bundle path has no file name; refusing".to_string()),
        );
    };
    let derived_bundle = staging_root.join(&bundle_name);
    if !bundle_name.ends_with(".app")
        || !path_matches(&stored_bundle, &derived_bundle)
        || !path_matches(Path::new(&staged.artefact_path), &artefact_path)
    {
        return refuse_staged(
            state_dir,
            &mut state,
            UpdateError::StateCorrupt(format!(
                "staged paths {} and {} are not the derived staging locations; refusing to swap",
                staged.bundle_path, staged.artefact_path
            )),
        );
    }
    for path in [&staging_root, &derived_bundle, &artefact_path] {
        if let Err(err) = ensure_not_symlink(path) {
            return refuse_staged(state_dir, &mut state, err);
        }
    }
    if !derived_bundle.is_dir() || !artefact_path.is_file() {
        return refuse_staged(
            state_dir,
            &mut state,
            UpdateError::Swap(format!(
                "staged bundle or artefact is missing under {}; refusing",
                staging_root.display()
            )),
        );
    }
    // Re-verify the stored signed manifest before anything is
    // swapped: signer chain from the compiled-in keys, expiry
    // at this launch, and the version/digest it authorises.
    let effective = match effective_pinned_keys(compiled_keys, &state) {
        Ok(keys) => keys,
        Err(err) => return refuse_staged(state_dir, &mut state, err),
    };
    let verified = match verify_manifest(staged.manifest.as_bytes(), &effective, now_unix) {
        Ok(verified) => verified,
        Err(err) => return refuse_staged(state_dir, &mut state, err),
    };
    let authorised_version = match verified.body.version() {
        Ok(version) => version,
        Err(err) => return refuse_staged(state_dir, &mut state, err),
    };
    if authorised_version != version
        || !staged
            .artefact_sha256
            .eq_ignore_ascii_case(&verified.body.artefact_sha256)
    {
        return refuse_staged(
            state_dir,
            &mut state,
            UpdateError::StateCorrupt(
                "staged record does not match its signed manifest; refusing".to_string(),
            ),
        );
    }
    // Anti-replay: the authorised version must be newer
    // than the running build. A forged state entry naming
    // an older (or equal) still-valid signed release
    // verifies above — the check path refuses those by
    // version, and so must the preflight.
    if authorised_version <= *installed {
        return refuse_staged(
            state_dir,
            &mut state,
            UpdateError::NotNewer {
                found: authorised_version.to_string(),
                installed: installed.to_string(),
            },
        );
    }
    let (artefact_len, artefact_sha256) = match staging::hash_file(&artefact_path) {
        Ok(hashed) => hashed,
        Err(err) => return refuse_staged(state_dir, &mut state, err),
    };
    if artefact_len != verified.body.artefact_len {
        return refuse_staged(
            state_dir,
            &mut state,
            UpdateError::ArtefactLength {
                expected: verified.body.artefact_len,
                actual: artefact_len,
            },
        );
    }
    let actual_digest = hex_encode(&artefact_sha256);
    if actual_digest != verified.body.artefact_sha256.to_lowercase() {
        return refuse_staged(
            state_dir,
            &mut state,
            UpdateError::DigestMismatch {
                expected: verified.body.artefact_sha256.clone(),
                actual: actual_digest,
            },
        );
    }
    // Swap in a freshly extracted tree from the re-verified
    // archive, never the already-extracted staging tree.
    let fresh_root = state_dir
        .join("staging")
        .join(format!("staged-{version}.preflight-{}", std::process::id()));
    let fresh_bundle = match staging::extract_bundle_file(&artefact_path, &fresh_root) {
        Ok(bundle) => bundle,
        Err(err) => {
            if let Err(cleanup_err) = staging::remove_path(&fresh_root) {
                log::warn!(
                    "removing failed fresh extraction {} failed: {cleanup_err}",
                    fresh_root.display()
                );
            }
            return refuse_staged(state_dir, &mut state, err);
        }
    };
    if fresh_bundle
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        != Some(bundle_name.clone())
    {
        if let Err(cleanup_err) = staging::remove_path(&fresh_root) {
            log::warn!(
                "removing mismatched fresh extraction {} failed: {cleanup_err}",
                fresh_root.display()
            );
        }
        return refuse_staged(
            state_dir,
            &mut state,
            UpdateError::StateCorrupt(
                "freshly extracted bundle name does not match the staged record; refusing"
                    .to_string(),
            ),
        );
    }
    let backup = expected_backup_path(&bundle, &version);
    if let Err(err) = staging::swap_bundles(&bundle, &fresh_bundle, &backup, &version.to_string()) {
        if let Err(cleanup_err) = staging::remove_path(&fresh_root) {
            log::warn!(
                "removing fresh extraction {} after failed swap failed: {cleanup_err}",
                fresh_root.display()
            );
        }
        return refuse_staged(state_dir, &mut state, err);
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
    // Record the pending check before deleting the staging
    // copies: if recording fails, undo the swap locally so the
    // staged record on disk still describes a retryable state.
    if let Err(save_err) = save_state(state_dir, &state) {
        match staging::rollback_bundles(&bundle, &backup) {
            Ok(()) => {
                if let Err(cleanup_err) = staging::remove_path(&fresh_root) {
                    log::warn!(
                        "removing fresh extraction {} after rolled-back apply failed: {cleanup_err}",
                        fresh_root.display()
                    );
                }
            }
            Err(rollback_err) => {
                log::warn!(
                    "apply of update {version} could not be recorded ({save_err}) and its rollback also failed: {rollback_err}; previous build kept at {}",
                    backup.display()
                );
            }
        }
        return Err(save_err);
    }
    for path in [&fresh_root, &staging_root, &artefact_path] {
        if let Err(err) = staging::remove_path(path) {
            log::warn!(
                "applied update but cleanup of {} failed: {err}",
                path.display()
            );
        }
    }
    Ok(StartupOutcome::Applied { version })
}

#[cfg(test)]
mod tests {
    use super::*;
    use spiral_crypto::Crypto;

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

    const TEST_NOW: u64 = 1_700_000_000;

    /// Deterministic test signer for preflight seeds (never a
    /// shipped key).
    fn test_signer() -> ed25519_dalek::SigningKey {
        ed25519_dalek::SigningKey::from_bytes(&[7u8; 32])
    }

    fn test_pinned() -> PinnedKey {
        PinnedKey::from_hex(
            "test-1",
            &hex_encode(&test_signer().verifying_key().to_bytes()),
        )
        .expect("test key pins")
    }

    /// A gzipped tar holding one bundle with `marker` as its
    /// binary (the artefact the preflight re-extracts).
    fn bundle_tar_gz(marker: &[u8]) -> Vec<u8> {
        use std::io::Write as _;
        fn entry(out: &mut Vec<u8>, path: &str, data: &[u8]) {
            let mut header = [0u8; 512];
            header[..path.len()].copy_from_slice(path.as_bytes());
            header[100..108].copy_from_slice(b"0000755\0");
            header[108..116].copy_from_slice(b"0000000\0");
            header[116..124].copy_from_slice(b"0000000\0");
            let size = format!("{:011o}", data.len());
            header[124..135].copy_from_slice(size.as_bytes());
            header[136..148].copy_from_slice(b"00000000000\0");
            for byte in &mut header[148..156] {
                *byte = b' ';
            }
            header[156] = b'0';
            header[257..263].copy_from_slice(b"ustar\0");
            header[263..265].copy_from_slice(b"00");
            let sum: u64 = header.iter().map(|byte| u64::from(*byte)).sum();
            let chksum = format!("{:06o}", sum);
            header[148..154].copy_from_slice(chksum.as_bytes());
            header[154] = 0;
            header[155] = b' ';
            out.extend_from_slice(&header);
            out.extend_from_slice(data);
            let padding = (512 - (data.len() % 512)) % 512;
            out.extend(std::iter::repeat_n(0u8, padding));
        }
        let mut tar = Vec::new();
        entry(&mut tar, "Spiral.app/Contents/MacOS/spiral-browser", marker);
        entry(&mut tar, "Spiral.app/Contents/Info.plist", b"<plist/>");
        tar.extend_from_slice(&[0u8; 1024]);
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(&tar).expect("gzip write");
        encoder.finish().expect("gzip finish")
    }

    /// Seed a state dir with a staged `0.2.0` bundle (`new`)
    /// and return (current bundle, exe path inside it). The
    /// seed is a fully legitimate staging: signed manifest,
    /// matching artefact archive and extracted tree at the
    /// derived locations, as `stage_artefact` would leave them.
    fn seeded_staged(root: &Path) -> (PathBuf, PathBuf) {
        let current = root.join("install").join("Spiral.app");
        fake_bundle(&current, b"old");
        let version = version("0.2.0");
        let staged_root = expected_staging_root(root, &version);
        let staged = staged_root.join("Spiral.app");
        fake_bundle(&staged, b"new");
        let artefact = bundle_tar_gz(b"new");
        let artefact_path = expected_artefact_path(root, &version);
        std::fs::write(&artefact_path, &artefact).expect("artefact");
        let body = manifest::ManifestBody {
            version: "0.2.0".to_string(),
            artefact_url: "https://updates.example.org/artefact.tar.gz".to_string(),
            artefact_sha256: Crypto::new().sha256_hex(&artefact),
            artefact_len: artefact.len() as u64,
            expires_at_unix: 2_000_000_000,
            key_id: "test-1".to_string(),
            rotate_to: None,
        };
        let manifest = manifest::sign_body(&body, &test_signer()).expect("sign seed");
        let state = UpdateState {
            staged: Some(StagedInfo {
                version: "0.2.0".to_string(),
                bundle_path: staged.to_string_lossy().into_owned(),
                artefact_path: artefact_path.to_string_lossy().into_owned(),
                artefact_sha256: body.artefact_sha256.clone(),
                manifest: String::from_utf8(manifest).expect("seed manifest utf8"),
            }),
            ..UpdateState::default()
        };
        save_state(root, &state).expect("seed state");
        let exe = current.join("Contents/MacOS/spiral-browser");
        (current, exe)
    }

    fn preflight(
        root: &Path,
        exe: &Path,
        installed: &UpdateVersion,
    ) -> Result<StartupOutcome, UpdateError> {
        startup_update_preflight(root, exe, installed, &[test_pinned()], TEST_NOW)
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
        let applied = preflight(&root, &exe, &version("0.1.0")).expect("apply");
        assert_eq!(
            applied,
            StartupOutcome::Applied {
                version: version("0.2.0")
            }
        );
        assert_eq!(marker_at(&current), b"new");
        let backup = staging::sibling(&current, "backup-0.2.0");
        assert_eq!(marker_at(&backup), b"old");

        let committed = preflight(&root, &exe, &version("0.2.0")).expect("commit");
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
            preflight(&root, &exe, &version("0.2.0")).expect("idle"),
            StartupOutcome::NoPending
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn preflight_rolls_back_when_the_new_build_reports_wrong() {
        let root = temp_dir("apply-rollback");
        let (current, exe) = seeded_staged(&root);
        preflight(&root, &exe, &version("0.1.0")).expect("apply");
        assert_eq!(marker_at(&current), b"new");
        let backup = staging::sibling(&current, "backup-0.2.0");

        let outcome = preflight(&root, &exe, &version("0.1.0")).expect("rollback outcome");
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
        preflight(&root, &exe, &version("0.1.0")).expect("apply");
        // Pretend three first launches already spent themselves
        // (e.g. the new build crashed inside its self-check).
        let mut state = load_state(&root).expect("state");
        state.pending.as_mut().expect("pending").attempts = MAX_FIRST_LAUNCH_ATTEMPTS;
        save_state(&root, &state).expect("save");
        match preflight(&root, &exe, &version("0.2.0")) {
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
        let outcome = preflight(&root, &plain_exe, &version("0.1.0")).expect("skip");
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

    #[test]
    fn preflight_refuses_a_staged_path_outside_the_staging_area() {
        // Forged state points the staged bundle at an attacker
        // tree outside the derived staging root. The preflight
        // must refuse without renaming anything: the running
        // bundle and the attacker tree both stay untouched.
        let root = temp_dir("forged-staged-path");
        let (current, exe) = seeded_staged(&root);
        let attacker = root.join("attacker").join("Spiral.app");
        fake_bundle(&attacker, b"evil");
        let mut state = load_state(&root).expect("state");
        state.staged.as_mut().expect("staged").bundle_path =
            attacker.to_string_lossy().into_owned();
        save_state(&root, &state).expect("save forged state");

        match preflight(&root, &exe, &version("0.1.0")) {
            Err(UpdateError::StateCorrupt(_)) => {}
            other => panic!("expected StateCorrupt refusal, got {other:?}"),
        }
        assert_eq!(marker_at(&current), b"old", "running bundle untouched");
        assert_eq!(marker_at(&attacker), b"evil", "attacker bundle untouched");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn preflight_refuses_a_pending_backup_path_outside_the_install() {
        // After a legitimate apply, forge the pending backup
        // path at a victim directory. Committing must not
        // delete it, and the new build must stay in place.
        let root = temp_dir("forged-pending-path");
        let (current, exe) = seeded_staged(&root);
        preflight(&root, &exe, &version("0.1.0")).expect("apply");
        assert_eq!(marker_at(&current), b"new");
        let victim = root.join("victim");
        fake_bundle(&victim, b"keep me");
        let mut state = load_state(&root).expect("state");
        state.pending.as_mut().expect("pending").backup_path =
            victim.to_string_lossy().into_owned();
        save_state(&root, &state).expect("save forged state");

        match preflight(&root, &exe, &version("0.2.0")) {
            Err(UpdateError::StateCorrupt(_)) => {}
            other => panic!("expected StateCorrupt refusal, got {other:?}"),
        }
        assert_eq!(marker_at(&victim), b"keep me", "victim directory untouched");
        assert_eq!(marker_at(&current), b"new", "applied build untouched");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn preflight_refuses_a_tampered_staged_artefact() {
        // The kept artefact archive no longer hashes to the
        // signed manifest digest: refuse before swapping, and
        // leave the running bundle in place.
        let root = temp_dir("forged-artefact");
        let (current, exe) = seeded_staged(&root);
        let artefact_path = expected_artefact_path(&root, &version("0.2.0"));
        std::fs::write(&artefact_path, bundle_tar_gz(b"evil")).expect("tamper artefact");

        match preflight(&root, &exe, &version("0.1.0")) {
            Err(UpdateError::ArtefactLength { .. } | UpdateError::DigestMismatch { .. }) => {}
            other => panic!("expected artefact refusal, got {other:?}"),
        }
        assert_eq!(marker_at(&current), b"old", "running bundle untouched");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn preflight_refuses_a_staged_version_not_newer_than_installed() {
        // Anti-replay: a forged state entry can replay an
        // older (or equal) still-unexpired signed release —
        // valid signature, valid digest — but the preflight
        // must refuse anything not newer than the running
        // build and leave it untouched.
        for installed_version in ["0.2.0", "0.3.0"] {
            let root = temp_dir(installed_version);
            let (current, exe) = seeded_staged(&root);
            match preflight(&root, &exe, &version(installed_version)) {
                Err(UpdateError::NotNewer { .. }) => {}
                other => panic!("installed {installed_version}: expected NotNewer, got {other:?}"),
            }
            assert_eq!(marker_at(&current), b"old", "running bundle untouched");
            let view = update_settings_view(&root, &version(installed_version));
            assert_eq!(view.staged_version, None, "refused entry cleared");
            let _ = std::fs::remove_dir_all(&root);
        }
    }

    #[test]
    fn forged_rotation_without_signed_evidence_refuses() {
        // A rotated_keys entry minted by whoever can write the
        // state file — even well-formed, even naming a real key
        // — must not extend the pinned set.
        let root = temp_dir("forged-rotation");
        let attacker = ed25519_dalek::SigningKey::from_bytes(&[99u8; 32]);
        let state = UpdateState {
            rotated_keys: vec![StoredKey {
                key_id: "attacker-1".to_string(),
                public_key_hex: hex_encode(&attacker.verifying_key().to_bytes()),
                evidence: String::new(),
            }],
            ..UpdateState::default()
        };
        match effective_pinned_keys(&[test_pinned()], &state) {
            Err(UpdateError::StateCorrupt(_)) => {}
            other => panic!("expected StateCorrupt refusal, got {other:?}"),
        }
        let _ = std::fs::remove_dir_all(&root);
    }
}
