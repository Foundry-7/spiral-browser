//! Agent settings surface data (M3-01, ADR 0030).
//!
//! The windowed shell's agent settings need two honest views
//! over machinery landed in M2: the models.dev provider picker
//! (M2-20) and the Bonsai Tier 2 component status (M2-25). This
//! module is the data layer only — it renders no widgets and
//! holds no authority. Picker rows come straight from a
//! [`RefreshOutcome`]: the catalogue source is preserved and a
//! worked-around refresh failure stays visible as
//! `refresh_error` text instead of being swallowed, matching
//! the models.dev client's own contract. Bonsai status reports
//! presence only; pin verification (size/SHA-256) stays in
//! `spiral-agent`'s `verify_bonsai_file`, which the voice
//! construction path already runs before anything executes.

use std::path::{Path, PathBuf};

use serde::Deserialize;
use spiral_agent::{bonsai_candidate, AgentMode, BonsaiCandidate, CatalogueSource, RefreshOutcome};
use thiserror::Error;

/// Agent server settings could not be read or validated.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum AgentServerSettingsError {
    #[error("agent server settings {path}: {reason}")]
    Invalid {
        /// File that failed.
        path: PathBuf,
        /// Why it was refused.
        reason: String,
    },
}

/// Shell-profile agent server configuration (M3-61): the agent
/// mode and operator-enrolled origins the MCP server judges calls
/// at. The defaults enrol nothing and run in `Act` mode, so
/// effectful actions on unenrolled origins stay denied.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentServerSettings {
    /// Gate operating mode.
    pub mode: AgentMode,
    /// Operator-enrolled origins (normalised serialised origins).
    pub trusted_origins: Vec<String>,
}

impl Default for AgentServerSettings {
    fn default() -> Self {
        Self {
            mode: AgentMode::Act,
            trusted_origins: Vec::new(),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawAgentServerSettings {
    #[serde(default)]
    mode: Option<String>,
    #[serde(default)]
    trusted_origins: Vec<String>,
}

impl AgentServerSettings {
    const FILE_NAME: &'static str = "agent-server.json";

    /// Load `<profile>/agent-server.json`, or the defaults when no
    /// profile is configured or the file is absent. A malformed
    /// file is an error, never silently replaced by defaults.
    pub fn load(profile_dir: Option<&Path>) -> Result<Self, AgentServerSettingsError> {
        let Some(dir) = profile_dir else {
            return Ok(Self::default());
        };
        let path = dir.join(Self::FILE_NAME);
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::default());
            }
            Err(err) => {
                return Err(AgentServerSettingsError::Invalid {
                    path,
                    reason: err.to_string(),
                });
            }
        };
        let raw: RawAgentServerSettings =
            serde_json::from_str(&text).map_err(|err| AgentServerSettingsError::Invalid {
                path: path.clone(),
                reason: err.to_string(),
            })?;
        let mode = match raw.mode.as_deref() {
            None | Some("act") => AgentMode::Act,
            Some("suggest") => AgentMode::Suggest,
            Some("observe") => AgentMode::Observe,
            Some(other) => {
                return Err(AgentServerSettingsError::Invalid {
                    path,
                    reason: format!("unknown mode {other:?}"),
                });
            }
        };
        let mut trusted_origins = Vec::with_capacity(raw.trusted_origins.len());
        for entry in raw.trusted_origins {
            let parsed = spiral_core::Url::parse(&entry).map_err(|err| {
                AgentServerSettingsError::Invalid {
                    path: path.clone(),
                    reason: format!("bad trusted origin {entry:?}: {err}"),
                }
            })?;
            if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
                return Err(AgentServerSettingsError::Invalid {
                    path,
                    reason: format!("trusted origin {entry:?} is not an http(s) origin"),
                });
            }
            trusted_origins.push(parsed.serialised_origin());
        }
        Ok(Self {
            mode,
            trusted_origins,
        })
    }
}

/// Where the agent server's egress ledger lives (M3-61): inside a
/// persistent profile, or a per-launch temporary file otherwise.
/// Returns `(path, temporary)`; a temporary ledger is removed when
/// the server stops.
#[must_use]
pub fn agent_ledger_location(profile_dir: Option<&Path>, ephemeral: bool) -> (PathBuf, bool) {
    if let Some(dir) = profile_dir.filter(|_| !ephemeral) {
        return (dir.join("agent-ledger.jsonl"), false);
    }
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    (
        std::env::temp_dir().join(format!(
            "spiral-agent-ledger-{}-{seq}.jsonl",
            std::process::id()
        )),
        true,
    )
}

/// One selectable provider/model row for the settings picker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProviderPickerRow {
    /// models.dev provider id (for example `anthropic`).
    pub provider_id: String,
    /// Provider display name from the catalogue.
    pub provider_name: String,
    /// Model id within the provider.
    pub model_id: String,
    /// Model display name from the catalogue.
    pub model_name: String,
    /// The model advertises tool calling.
    pub tool_call: bool,
    /// Catalogue context-window limit in tokens (0 = unknown).
    pub context_limit: u64,
}

/// The settings view over one catalogue refresh outcome.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentSettingsView {
    /// Picker rows in catalogue order (provider id, then model
    /// id — the parser sorts both, so order is deterministic).
    pub rows: Vec<ProviderPickerRow>,
    /// Where the catalogue came from this load.
    pub source: CatalogueSource,
    /// Worked-around refresh failure, preserved verbatim for
    /// display; `None` on a clean live/revalidated load.
    pub refresh_error: Option<String>,
}

/// Build the picker view from a refresh outcome. A failure that
/// was worked around (stale cache or bundled snapshot served)
/// is surfaced, never hidden: the operator sees stale data
/// labelled as stale.
#[must_use]
pub fn provider_picker(outcome: &RefreshOutcome) -> AgentSettingsView {
    AgentSettingsView {
        rows: outcome
            .catalogue
            .providers
            .iter()
            .flat_map(|provider| {
                provider.models.iter().map(move |model| ProviderPickerRow {
                    provider_id: provider.id.clone(),
                    provider_name: provider.name.clone(),
                    model_id: model.id.clone(),
                    model_name: model.name.clone(),
                    tool_call: model.tool_call,
                    context_limit: model.context_limit,
                })
            })
            .collect(),
        source: outcome.source,
        refresh_error: outcome.refresh_error.as_ref().map(ToString::to_string),
    }
}

/// Presence status of one pinned Bonsai component pair (model
/// file + llama-completion binary) for the install surface.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BonsaiComponentStatus {
    /// Both files exist; pin verification still runs at voice
    /// construction (`verify_bonsai_file`), not here.
    Ready {
        /// The pinned candidate the status describes.
        candidate: BonsaiCandidate,
        /// Model file path that exists.
        model_path: PathBuf,
        /// llama-completion binary path that exists.
        llama_completion: PathBuf,
    },
    /// At least one component is absent; the missing paths are
    /// named so the install surface can say what to fetch.
    Missing {
        /// The pinned candidate the status describes.
        candidate: BonsaiCandidate,
        /// Every absent component path, model first.
        missing: Vec<PathBuf>,
    },
    /// No pinned candidate carries this id.
    UnknownCandidate {
        /// The id the caller asked for.
        candidate_id: String,
    },
}

/// Report component presence for `candidate_id` at the given
/// paths. Presence only: a present file is not yet a verified
/// file (size/digest pinning happens in `spiral-agent`).
#[must_use]
pub fn bonsai_component_status(
    candidate_id: &str,
    model_path: impl AsRef<Path>,
    llama_completion: impl AsRef<Path>,
) -> BonsaiComponentStatus {
    let Some(candidate) = bonsai_candidate(candidate_id).copied() else {
        return BonsaiComponentStatus::UnknownCandidate {
            candidate_id: candidate_id.to_string(),
        };
    };
    let model_path = model_path.as_ref();
    let llama_completion = llama_completion.as_ref();
    let mut missing = Vec::new();
    if !model_path.is_file() {
        missing.push(model_path.to_path_buf());
    }
    if !llama_completion.is_file() {
        missing.push(llama_completion.to_path_buf());
    }
    if missing.is_empty() {
        BonsaiComponentStatus::Ready {
            candidate,
            model_path: model_path.to_path_buf(),
            llama_completion: llama_completion.to_path_buf(),
        }
    } else {
        BonsaiComponentStatus::Missing { candidate, missing }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use spiral_agent::{bundled_catalogue, ModelsDevError};

    #[test]
    fn picker_rows_come_from_the_bundled_catalogue() {
        let catalogue = bundled_catalogue().expect("bundled catalogue parses");
        let outcome = RefreshOutcome {
            catalogue,
            source: CatalogueSource::Bundled,
            refresh_error: None,
        };
        let view = provider_picker(&outcome);
        assert!(!view.rows.is_empty(), "bundled snapshot has providers");
        assert_eq!(view.source, CatalogueSource::Bundled);
        assert_eq!(view.refresh_error, None);
        // Catalogue order is provider-sorted; the picker must
        // not reorder it.
        assert!(view.rows.windows(2).all(|pair| {
            (pair[0].provider_id.as_str(), pair[0].model_id.as_str())
                <= (pair[1].provider_id.as_str(), pair[1].model_id.as_str())
        }));
    }

    #[test]
    fn picker_preserves_a_worked_around_refresh_failure() {
        let catalogue = bundled_catalogue().expect("bundled catalogue parses");
        let outcome = RefreshOutcome {
            catalogue,
            source: CatalogueSource::Cache,
            refresh_error: Some(ModelsDevError::Transport("dns blew up".to_string())),
        };
        let view = provider_picker(&outcome);
        let shown = view.refresh_error.expect("failure stays visible");
        assert!(shown.contains("dns blew up"), "{shown}");
    }

    #[test]
    fn agent_server_settings_default_and_validate() {
        let dir = std::env::temp_dir().join(format!("spiral-m361-settings-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        assert_eq!(
            AgentServerSettings::load(Some(&dir)).expect("missing file defaults"),
            AgentServerSettings::default()
        );
        assert_eq!(
            AgentServerSettings::load(None).expect("no profile defaults"),
            AgentServerSettings::default()
        );
        std::fs::write(
            dir.join("agent-server.json"),
            r#"{"mode": "suggest", "trusted_origins": ["https://Shop.Example:443/path"]}"#,
        )
        .expect("write settings");
        let loaded = AgentServerSettings::load(Some(&dir)).expect("valid settings");
        assert_eq!(loaded.mode, AgentMode::Suggest);
        assert_eq!(
            loaded.trusted_origins,
            vec!["https://shop.example".to_string()]
        );
        std::fs::write(dir.join("agent-server.json"), r#"{"mode": "typo"}"#).expect("write bad");
        assert!(AgentServerSettings::load(Some(&dir)).is_err());
        std::fs::write(
            dir.join("agent-server.json"),
            r#"{"trusted_origins": ["not a url"]}"#,
        )
        .expect("write bad origin");
        assert!(AgentServerSettings::load(Some(&dir)).is_err());
        std::fs::write(
            dir.join("agent-server.json"),
            r#"{"trusted_origins": ["ftp://example.test"]}"#,
        )
        .expect("write non-http origin");
        assert!(AgentServerSettings::load(Some(&dir)).is_err());
        std::fs::write(dir.join("agent-server.json"), r#"{"extra": 1}"#).expect("write extra");
        assert!(AgentServerSettings::load(Some(&dir)).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn agent_ledger_location_is_profile_or_temporary() {
        let dir = std::env::temp_dir().join(format!("spiral-m361-ledger-{}", std::process::id()));
        let (path, temporary) = agent_ledger_location(Some(&dir), false);
        assert_eq!(path, dir.join("agent-ledger.jsonl"));
        assert!(!temporary);
        let (ephemeral_path, ephemeral_temporary) = agent_ledger_location(Some(&dir), true);
        assert!(
            ephemeral_temporary,
            "ephemeral profiles never keep a ledger file"
        );
        assert!(ephemeral_path.starts_with(std::env::temp_dir()));
        let (temp_path, temp_temporary) = agent_ledger_location(None, false);
        assert!(temp_temporary);
        assert!(temp_path.starts_with(std::env::temp_dir()));
        assert_ne!(ephemeral_path, temp_path);
    }

    #[test]
    fn bonsai_status_names_missing_components_and_unknown_ids() {
        let dir = std::env::temp_dir();
        let absent_model = dir.join("spiral-m301-absent-model.gguf");
        let absent_binary = dir.join("spiral-m301-absent-llama-completion");
        let _ = std::fs::remove_file(&absent_model);
        let _ = std::fs::remove_file(&absent_binary);
        match bonsai_component_status("bonsai-1bit-4b", &absent_model, &absent_binary) {
            BonsaiComponentStatus::Missing { candidate, missing } => {
                assert_eq!(candidate.id, "bonsai-1bit-4b");
                assert_eq!(missing, vec![absent_model.clone(), absent_binary.clone()]);
            }
            other => panic!("expected Missing, got {other:?}"),
        }
        match bonsai_component_status("bonsai-9bit-99b", &absent_model, &absent_binary) {
            BonsaiComponentStatus::UnknownCandidate { candidate_id } => {
                assert_eq!(candidate_id, "bonsai-9bit-99b");
            }
            other => panic!("expected UnknownCandidate, got {other:?}"),
        }
    }
}
