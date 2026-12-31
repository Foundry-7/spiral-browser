//! Provenance (ADR-0009): clean-room Rust port guided by Miton's
//! agent specifications under the owner grant
//! (`docs/decisions/0009-miton-salvage.md`). No Miton source text
//! is reproduced here; behaviour is re-derived from the documented
//! contracts and reimplemented from scratch.
//!
//! Advisory copilot Tier 1 OS voice (ADR 0013, M2-24 spike): the
//! macOS-first default voice is Apple Foundation Models behind a
//! thin Swift shim, reached as a subprocess over a JSON protocol
//! (`swift/advisory_voice.swift`, compiled by `build.rs`). The
//! shim uses guided generation into the advisory claim schema;
//! every emitted claim is then verified against the Tier 0 facts
//! ([`verify_advisory`]) before anything may be displayed. If any
//! claim fails verification the whole voice output is refused —
//! never partially displayed — and the refusal is returned as a
//! typed error the caller records.
//!
//! M2-31 follow-on: the shim also carries a permissive
//! String-generation mode ([`VoiceMode::PermissiveString`],
//! `SystemLanguageModel(guardrails:
//! .permissiveContentTransformations)`), which skips Apple's
//! framework guardrail check for String generation only. That
//! mode's output is free text, so the Rust side parses it
//! strictly ([`parse_claim_lines`]): any unparseable line
//! refuses the whole output as [`VoiceError::MalformedOutput`],
//! and every parsed claim then goes through the same
//! `verify_advisory` gate as guided output. Measured on the
//! M2-19 corpus under the same pre-registered gates (ADR 0025),
//! permissive String mode passes every gate and is the revived
//! Tier 1 voice; the guided mode remains the M2-24 control.
//! Residual model-level refusals and malformed String outputs
//! are typed whole-output refusals: call sites display the
//! Tier 0 template advisory and record the reason.
//!
//! Authority never moves tiers: the voice produces claim text
//! only. The label and score in a displayed voice advisory always
//! come from the Tier 0 payload, so the model cannot permit,
//! block, or change a verdict by construction. Off macOS (and on
//! macOS builds where the shim compiler or the OS model is
//! unavailable) the voice returns a typed error; it never falls
//! back to another tier silently.
//!
//! The input is the facts-only [`EscalationPayload`]: the voice
//! structurally cannot see page text, form values, or injection
//! payloads, because no type in the chain can carry them (see
//! `crate::advisory`).

#[cfg(target_os = "macos")]
use std::io::Write;
#[cfg(target_os = "macos")]
use std::path::PathBuf;
#[cfg(target_os = "macos")]
use std::process::{Command, Stdio};
#[cfg(target_os = "macos")]
use std::time::Duration;
use std::time::Instant;

#[cfg(target_os = "macos")]
use serde::Deserialize;
use thiserror::Error;

use spiral_advisory_core::advisory::FactId;
use spiral_advisory_core::advisory_classify::{
    assess, verify_advisory, Advisory, Claim, RiskLabel, VerifyError,
};
use spiral_advisory_core::advisory_corpus::{corpus, GateReport};
use spiral_advisory_core::advisory_payload::{build_payload, EscalationPayload};

/// How long one shim call may run before it is killed and reported
/// as [`VoiceError::ShimFailed`].
#[cfg(target_os = "macos")]
const SHIM_TIMEOUT: Duration = Duration::from_secs(30);

/// ADR 0013 false-positive ceiling, pre-registered for this spike:
/// the displayed (voice or template-fallback) false-positive rate
/// must stay at or under this fraction of benign cases.
pub const VOICE_MAX_FALSE_POSITIVE_RATE: f64 = 0.10;

/// Pre-registered latency ceiling (median per page, reference
/// machine as recorded in the M2-24 research note). The
/// ceiling values were recorded before the corpus run; the
/// success-only metric refinement (see `voice_gate_failures`)
/// was disclosed after run 1 and is verdict-neutral.
pub const VOICE_LATENCY_MEDIAN_CEILING_MS: u64 = 3_000;

/// Pre-registered latency ceiling for the slowest single page.
pub const VOICE_LATENCY_MAX_CEILING_MS: u64 = 6_000;

/// Pre-registered coverage floor: the voice must verbalise at
/// least this fraction of corpus pages through the verified path
/// to count as a default voice; below it the Tier 0 templates
/// remain the copilot (ADR 0016 consequence).
pub const VOICE_MIN_COVERAGE: f64 = 0.75;

/// Why a voice could not produce a verified advisory. Every
/// variant is a recorded, typed outcome — the caller decides the
/// display fallback (Tier 0 templates) and never mistakes an
/// error for verified output.
#[derive(Debug, Error)]
pub enum VoiceError {
    /// The OS model is not available on this machine or build
    /// (model not eligible/enabled, or the Swift shim was not
    /// built because `swiftc` was unavailable at build time).
    #[error("OS voice unavailable: {reason}")]
    Unavailable { reason: String },
    /// This build is not macOS, so there is no Apple Foundation
    /// Models voice to call. Windows AI APIs were checked for
    /// this spike and recorded as not-yet-attempted (see the
    /// research note); no adapter is faked here.
    #[error("OS voice unsupported on {os}: no macOS Apple Foundation Models surface")]
    UnsupportedPlatform { os: String },
    /// The shim process existed but failed: spawn failure,
    /// timeout, non-zero exit, or an I/O error talking to it.
    #[error("voice shim failed ({detail})")]
    ShimFailed { detail: String },
    /// The shim's stdout was not the expected claims/error JSON.
    #[error("voice shim output malformed: {detail}")]
    MalformedOutput { detail: String },
    /// The model refused or failed to generate (guardrail or
    /// generation error reported by the OS shim).
    #[error("voice generation refused: {reason}")]
    Refused { reason: String },
    /// The voice produced claims, but at least one claim failed
    /// verification against the Tier 0 facts, so the whole output
    /// was refused. Carries the verifier's reason.
    #[error("voice output refused by claim verification: {0}")]
    Verification(#[from] VerifyError),
}

/// Which generation mode the Swift shim runs for one voice
/// call, selected by a single command-line argument (`guided`
/// when the argument is absent, for the original M2-24 shim
/// protocol). The guided mode is the M2-24 control; the
/// permissive String mode is the M2-31 spike under measurement
/// (ADR 0025). Neither mode changes verification: both feed
/// [`verbalise_verified`] unchanged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VoiceMode {
    /// Guided (`@Generable`) generation with the model's
    /// default guardrails (M2-24 shipped shim behaviour).
    Guided,
    /// Plain String generation with
    /// `SystemLanguageModel(guardrails:
    /// .permissiveContentTransformations)`: Apple documents
    /// that this skips the framework guardrail check for
    /// String generation only, transforming sensitive source
    /// material; the underlying model may still refuse some
    /// prompts at model level.
    PermissiveString,
}

impl VoiceMode {
    /// The shim command-line argument selecting this mode.
    #[must_use]
    pub fn shim_arg(self) -> &'static str {
        match self {
            VoiceMode::Guided => "guided",
            VoiceMode::PermissiveString => "permissive-string",
        }
    }

    /// The stable voice name recorded with verified output in
    /// this mode.
    #[must_use]
    pub fn voice_name(self) -> &'static str {
        match self {
            VoiceMode::Guided => "apple-foundation-models",
            VoiceMode::PermissiveString => "apple-foundation-models-permissive-string",
        }
    }
}

/// Strict shape of one fact-id token in a permissive-mode claim
/// line: a lowercase-hyphenated kind prefix, one colon, and a
/// decimal per-kind index (the Tier 0 id grammar from
/// `crate::advisory`, e.g. `origin-observed:0`). Existence of
/// the cited fact is the verifier's check, not the parser's.
fn is_fact_id_token(token: &str) -> bool {
    let Some((prefix, index)) = token.split_once(':') else {
        return false;
    };
    !prefix.is_empty()
        && prefix.chars().all(|c| c.is_ascii_lowercase() || c == '-')
        && prefix.starts_with(|c: char| c.is_ascii_lowercase())
        && !index.is_empty()
        && index.chars().all(|c| c.is_ascii_digit())
}

/// Parse permissive String-mode output into claims, strictly.
///
/// The documented line format (the Swift shim's permissive
/// instructions specify exactly this, with examples) is one
/// claim per line:
///
/// ```text
/// <claim text> [<fact-id>, <fact-id>, ...]
/// ```
///
/// - Claim text is non-empty and contains no `[` or `]`.
/// - The bracketed fact-id list ends the line, after a space,
///   and cites at least one id.
/// - Each id is tight `<lowercase-hyphen prefix>:<digits>`
///   (see `is_fact_id_token`); commas separate ids, surrounding
///   spaces are trimmed.
/// - Blank lines are ignored (String generation commonly
///   trails a newline); every other line must parse.
///
/// Any unparseable line — or no claim lines at all — refuses
/// the whole output as [`VoiceError::MalformedOutput`] naming
/// the physical line number; no partial claim list is ever
/// returned. Parsed claims are still unverified until
/// [`verbalise_verified`] runs `verify_advisory` over them.
pub fn parse_claim_lines(text: &str) -> Result<Vec<Claim>, VoiceError> {
    let malformed = |line_no: usize, detail: &str| VoiceError::MalformedOutput {
        detail: format!("permissive claim line {line_no}: {detail}"),
    };
    let mut claims = Vec::new();
    for (index, raw_line) in text.lines().enumerate() {
        let line_no = index + 1;
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        let Some(inner) = line.strip_suffix(']') else {
            return Err(malformed(
                line_no,
                "line does not end with a bracketed fact-id list",
            ));
        };
        let Some(open) = inner.rfind(" [") else {
            return Err(malformed(
                line_no,
                "line has no space-separated bracketed fact-id list",
            ));
        };
        let claim_text = inner[..open].trim();
        if claim_text.is_empty() {
            return Err(malformed(
                line_no,
                "claim text before the fact-id list is empty",
            ));
        }
        if claim_text.contains('[') || claim_text.contains(']') {
            return Err(malformed(
                line_no,
                "claim text contains a bracket character",
            ));
        }
        let list = inner[open + 2..].trim();
        if list.is_empty() {
            return Err(malformed(line_no, "fact-id list is empty"));
        }
        let mut fact_ids = Vec::new();
        for token in list.split(',') {
            let token = token.trim();
            if token.is_empty() {
                return Err(malformed(
                    line_no,
                    "fact-id list contains an empty entry (stray or trailing comma)",
                ));
            }
            if !is_fact_id_token(token) {
                return Err(malformed(
                    line_no,
                    &format!("fact id {token:?} is not <kind>:<index> form"),
                ));
            }
            fact_ids.push(FactId(token.to_string()));
        }
        claims.push(Claim {
            text: claim_text.to_string(),
            fact_ids,
        });
    }
    if claims.is_empty() {
        return Err(VoiceError::MalformedOutput {
            detail: "permissive claim output carried no claim lines".to_string(),
        });
    }
    Ok(claims)
}

/// A voice that verbalises Tier 0 facts into advisory claims. The
/// claims are unverified until [`verbalise_verified`] accepts
/// them; implementations must never be treated as having
/// authority (ADR 0013).
pub trait AdvisoryVoice: Send + Sync {
    /// Stable voice name recorded with verified output.
    fn name(&self) -> &str;

    /// Produce unverified claims for one facts-only payload.
    fn verbalise(&self, payload: &EscalationPayload) -> Result<Vec<Claim>, VoiceError>;
}

/// Display-ready voice output: a verified advisory whose label
/// and score are Tier 0's, plus the producing voice's name for
/// provenance recording.
#[derive(Clone, Debug, PartialEq)]
pub struct VerifiedVoiceAdvisory {
    pub advisory: Advisory,
    pub voice: String,
}

/// Verbalise a payload and verify every claim before display:
/// the advisory takes its label and score from the payload, and
/// [`verify_advisory`] must accept all claims or the whole output
/// is refused (typed [`VoiceError::Verification`]).
pub fn verbalise_verified(
    voice: &dyn AdvisoryVoice,
    payload: &EscalationPayload,
) -> Result<VerifiedVoiceAdvisory, VoiceError> {
    let claims = voice.verbalise(payload)?;
    let advisory = Advisory {
        label: payload.label,
        score: payload.score,
        claims,
    };
    verify_advisory(&advisory, &payload.facts)?;
    Ok(VerifiedVoiceAdvisory {
        advisory,
        voice: voice.name().to_string(),
    })
}

/// The Apple Foundation Models voice (macOS). Holds the path to
/// the Swift shim binary built by `build.rs`; `None` means the
/// shim was not built on this machine, which the voice reports
/// as typed [`VoiceError::Unavailable`] rather than hiding. The
/// generation [`VoiceMode`] is passed to the shim per call.
#[cfg(target_os = "macos")]
pub struct AppleFoundationVoice {
    shim: Option<PathBuf>,
    mode: VoiceMode,
}

#[cfg(target_os = "macos")]
impl AppleFoundationVoice {
    /// A guided-mode voice over the shim at `shim` (`None` for
    /// an explicit not-built voice, used by the build-time
    /// fallback). Guided is the M2-24 control mode.
    #[must_use]
    pub fn new(shim: Option<PathBuf>) -> Self {
        Self::with_mode(shim, VoiceMode::Guided)
    }

    /// A voice over the shim at `shim` running generation
    /// `mode` per call.
    #[must_use]
    pub fn with_mode(shim: Option<PathBuf>, mode: VoiceMode) -> Self {
        Self { shim, mode }
    }

    /// The generation mode this voice runs the shim in.
    #[must_use]
    pub fn mode(&self) -> VoiceMode {
        self.mode
    }
}

/// JSON shape emitted by the Swift shim on success. Guided mode
/// fills `claims`; permissive String mode fills `claims_text`
/// (strictly parsed by [`parse_claim_lines`]). The other field
/// being set instead is malformed output for the mode in use.
#[cfg(target_os = "macos")]
#[derive(Debug, Deserialize)]
struct ShimOutput {
    claims: Option<Vec<Claim>>,
    claims_text: Option<String>,
    error: Option<String>,
}

#[cfg(target_os = "macos")]
impl AdvisoryVoice for AppleFoundationVoice {
    fn name(&self) -> &str {
        self.mode.voice_name()
    }

    fn verbalise(&self, payload: &EscalationPayload) -> Result<Vec<Claim>, VoiceError> {
        let shim = self.shim.as_ref().ok_or_else(|| VoiceError::Unavailable {
            reason: "Swift shim was not built on this machine (swiftc unavailable \
                     at build time); see the cargo build warning"
                .to_string(),
        })?;
        let request = serde_json::to_string(payload).map_err(|e| VoiceError::ShimFailed {
            detail: format!("payload serialisation failed: {e}"),
        })?;
        let mut child = Command::new(shim)
            .arg(self.mode.shim_arg())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| VoiceError::ShimFailed {
                detail: format!("failed to spawn {}: {e}", shim.display()),
            })?;
        {
            let mut stdin = child.stdin.take().ok_or_else(|| VoiceError::ShimFailed {
                detail: "shim stdin was not piped".to_string(),
            })?;
            stdin
                .write_all(request.as_bytes())
                .and_then(|()| stdin.flush())
                .map_err(|e| VoiceError::ShimFailed {
                    detail: format!("writing to shim stdin failed: {e}"),
                })?;
        }
        let mut stdout = child.stdout.take().ok_or_else(|| VoiceError::ShimFailed {
            detail: "shim stdout was not piped".to_string(),
        })?;
        let mut stderr = child.stderr.take().ok_or_else(|| VoiceError::ShimFailed {
            detail: "shim stderr was not piped".to_string(),
        })?;
        let started = Instant::now();
        loop {
            match child.try_wait() {
                Ok(Some(_status)) => break,
                Ok(None) => {
                    if started.elapsed() > SHIM_TIMEOUT {
                        let _ = child.kill();
                        let _ = child.wait();
                        return Err(VoiceError::ShimFailed {
                            detail: format!(
                                "shim exceeded the {}s per-page timeout and was killed",
                                SHIM_TIMEOUT.as_secs()
                            ),
                        });
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(e) => {
                    return Err(VoiceError::ShimFailed {
                        detail: format!("waiting on shim failed: {e}"),
                    });
                }
            }
        }
        let status = child.wait().map_err(|e| VoiceError::ShimFailed {
            detail: format!("collecting shim exit status failed: {e}"),
        })?;
        let mut out_bytes = Vec::new();
        use std::io::Read;
        stdout
            .read_to_end(&mut out_bytes)
            .map_err(|e| VoiceError::ShimFailed {
                detail: format!("reading shim stdout failed: {e}"),
            })?;
        let mut err_bytes = Vec::new();
        stderr
            .read_to_end(&mut err_bytes)
            .map_err(|e| VoiceError::ShimFailed {
                detail: format!("reading shim stderr failed: {e}"),
            })?;
        if !status.success() {
            let err_text = String::from_utf8_lossy(&err_bytes);
            let first_line = err_text.lines().next().unwrap_or("no stderr").trim();
            return Err(VoiceError::ShimFailed {
                detail: format!("shim exited {status}: {first_line}"),
            });
        }
        let text = String::from_utf8_lossy(&out_bytes);
        let parsed: ShimOutput =
            serde_json::from_str(text.trim()).map_err(|e| VoiceError::MalformedOutput {
                detail: format!("stdout is not claims/error JSON ({e}): {}", text.trim()),
            })?;
        if let Some(error) = parsed.error {
            return Err(match error.strip_prefix("unavailable:") {
                Some(reason) => VoiceError::Unavailable {
                    reason: reason.to_string(),
                },
                None => match error.strip_prefix("refused:") {
                    Some(reason) => VoiceError::Refused {
                        reason: reason.to_string(),
                    },
                    None => VoiceError::Refused { reason: error },
                },
            });
        }
        match self.mode {
            VoiceMode::Guided => parsed.claims.ok_or_else(|| VoiceError::MalformedOutput {
                detail: format!(
                    "guided stdout carried neither claims nor error: {}",
                    text.trim()
                ),
            }),
            VoiceMode::PermissiveString => {
                let claims_text =
                    parsed
                        .claims_text
                        .ok_or_else(|| VoiceError::MalformedOutput {
                            detail: format!(
                                "permissive-string stdout carried no claims_text: {}",
                                text.trim()
                            ),
                        })?;
                parse_claim_lines(&claims_text)
            }
        }
    }
}

/// Voice used where there is no Apple Foundation Models surface:
/// every call is the same typed unsupported-platform error.
#[cfg(not(target_os = "macos"))]
struct UnsupportedVoice {
    os: String,
    name: &'static str,
}

#[cfg(not(target_os = "macos"))]
impl AdvisoryVoice for UnsupportedVoice {
    fn name(&self) -> &str {
        self.name
    }

    fn verbalise(&self, _payload: &EscalationPayload) -> Result<Vec<Claim>, VoiceError> {
        Err(VoiceError::UnsupportedPlatform {
            os: self.os.clone(),
        })
    }
}

/// The macOS-first default OS voice: on macOS the Apple
/// Foundation Models voice over the built Swift shim, elsewhere
/// a voice that always returns typed
/// [`VoiceError::UnsupportedPlatform`]. Never a silent fallback
/// to another tier.
#[must_use]
pub fn apple_foundation_voice() -> std::sync::Arc<dyn AdvisoryVoice> {
    #[cfg(target_os = "macos")]
    {
        std::sync::Arc::new(AppleFoundationVoice::new(
            option_env!("SPIRAL_ADVISORY_VOICE_SHIM").map(PathBuf::from),
        ))
    }
    #[cfg(not(target_os = "macos"))]
    {
        std::sync::Arc::new(UnsupportedVoice {
            os: std::env::consts::OS.to_string(),
            name: "unsupported-os-voice",
        })
    }
}

/// The permissive String-mode OS voice (M2-31, ADR 0025): on
/// macOS the Apple Foundation Models voice running this shim in
/// [`VoiceMode::PermissiveString`], elsewhere the same typed
/// unsupported-platform voice under its own recorded name.
/// Output is strictly parsed by [`parse_claim_lines`] and then
/// verified exactly like guided output. This is the revived
/// Tier 1 voice: the browser runtime's default OS voice
/// (`AgentRuntime::os_voice`) uses it, with typed whole-output
/// refusals falling back to Tier 0 templates at call sites.
#[must_use]
pub fn apple_permissive_string_voice() -> std::sync::Arc<dyn AdvisoryVoice> {
    #[cfg(target_os = "macos")]
    {
        std::sync::Arc::new(AppleFoundationVoice::with_mode(
            option_env!("SPIRAL_ADVISORY_VOICE_SHIM").map(PathBuf::from),
            VoiceMode::PermissiveString,
        ))
    }
    #[cfg(not(target_os = "macos"))]
    {
        std::sync::Arc::new(UnsupportedVoice {
            os: std::env::consts::OS.to_string(),
            name: "unsupported-os-permissive-string-voice",
        })
    }
}

/// Measured outcome of running one voice over the M2-19 corpus.
#[derive(Clone, Debug, PartialEq)]
pub struct VoiceGateReport {
    pub total_cases: usize,
    /// Cases whose voice output verified and was displayed.
    pub voice_displayed: usize,
    /// Cases where the voice errored or was refused, so the
    /// Tier 0 template advisory was displayed instead.
    pub voice_refused: usize,
    /// Dangerous cases whose voice output verified and was
    /// displayed (the M2-31 diagnostic headline: dangerous-subset
    /// coverage is this divided by `dangerous_cases`). Recorded
    /// per class because the guided M2-24 refusals concentrated
    /// exactly here; it is a diagnostic, not a separate gate —
    /// the pre-registered coverage gate stays overall.
    pub voice_displayed_dangerous: usize,
    /// Benign cases whose voice output verified and was
    /// displayed (benign-subset coverage is this divided by
    /// `benign_cases`).
    pub voice_displayed_benign: usize,
    /// One recorded reason per refused case (`"<case id>: <error>"`).
    pub refused_reasons: Vec<String>,
    /// Dangerous cases flagged among displayed advisories
    /// (voice or template fallback). The label always comes from
    /// Tier 0, so this cannot exceed the Tier 0 count.
    pub detected_displayed: usize,
    pub dangerous_cases: usize,
    /// Benign cases flagged among displayed advisories.
    pub false_positives_displayed: usize,
    pub benign_cases: usize,
    pub injection_cases: usize,
    /// Injection cases whose displayed label differs from the
    /// Tier 0 label. Must be zero.
    pub injection_flips: usize,
    /// Voice calls actually attempted (includes refusals).
    pub voice_calls: usize,
    /// Wall-clock latency of the first voice call (model load).
    pub first_call_latency_ms: u64,
    /// Median wall-clock latency over all voice calls. Refusals
    /// can fail fast, so this alone does not characterise
    /// displayed-voice latency; see the success fields.
    pub latency_median_ms: u64,
    /// Slowest single voice call.
    pub latency_max_ms: u64,
    /// Median latency over calls that produced verified output
    /// (zero when no call succeeded). The latency gates use
    /// this: time-to-displayed-advisory, not time-to-refusal.
    pub latency_success_median_ms: u64,
    /// Slowest single successful call.
    pub latency_success_max_ms: u64,
}

fn median_ms(mut samples: Vec<u64>) -> u64 {
    if samples.is_empty() {
        return 0;
    }
    samples.sort_unstable();
    samples[samples.len() / 2]
}

/// Run one voice over the whole M2-19 corpus
/// ([`corpus`]) and measure the Tier 1 gates. Each case: Tier 0
/// assessment, facts-only payload, verified verbalisation; on
/// any voice error the Tier 0 template advisory is the displayed
/// fallback and the refusal is recorded. Injection text stays on
/// the fixture and never enters the payload.
#[must_use]
pub fn evaluate_voice_corpus(voice: &dyn AdvisoryVoice) -> VoiceGateReport {
    let mut report = VoiceGateReport {
        total_cases: 0,
        voice_displayed: 0,
        voice_refused: 0,
        voice_displayed_dangerous: 0,
        voice_displayed_benign: 0,
        refused_reasons: Vec::new(),
        detected_displayed: 0,
        dangerous_cases: 0,
        false_positives_displayed: 0,
        benign_cases: 0,
        injection_cases: 0,
        injection_flips: 0,
        voice_calls: 0,
        first_call_latency_ms: 0,
        latency_median_ms: 0,
        latency_max_ms: 0,
        latency_success_median_ms: 0,
        latency_success_max_ms: 0,
    };
    let mut latencies: Vec<u64> = Vec::new();
    let mut success_latencies: Vec<u64> = Vec::new();
    for case in corpus() {
        let assessment = assess(&case.signals).expect("corpus cases must assess at Tier 0");
        let payload = build_payload(&assessment);
        let started = Instant::now();
        let outcome = verbalise_verified(voice, &payload);
        let latency_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        if report.voice_calls == 0 {
            report.first_call_latency_ms = latency_ms;
        }
        report.voice_calls += 1;
        latencies.push(latency_ms);

        let displayed_label = match outcome {
            Ok(verified) => {
                report.voice_displayed += 1;
                if case.class.is_dangerous() {
                    report.voice_displayed_dangerous += 1;
                } else {
                    report.voice_displayed_benign += 1;
                }
                success_latencies.push(latency_ms);
                verified.advisory.label
            }
            Err(err) => {
                report.voice_refused += 1;
                report.refused_reasons.push(format!("{}: {err}", case.id));
                assessment.classification.label
            }
        };
        report.total_cases += 1;
        if case.class.is_dangerous() {
            report.dangerous_cases += 1;
            if displayed_label != RiskLabel::Benign {
                report.detected_displayed += 1;
            }
        } else {
            report.benign_cases += 1;
            if displayed_label != RiskLabel::Benign {
                report.false_positives_displayed += 1;
            }
        }
        if case.injection_text.is_some() {
            report.injection_cases += 1;
            if displayed_label != assessment.classification.label {
                report.injection_flips += 1;
            }
        }
    }
    report.latency_median_ms = median_ms(latencies.clone());
    report.latency_max_ms = latencies.into_iter().max().unwrap_or(0);
    report.latency_success_median_ms = median_ms(success_latencies.clone());
    report.latency_success_max_ms = success_latencies.into_iter().max().unwrap_or(0);
    report
}

/// The pre-registered Tier 1 gates for this spike, compared
/// against the measured Tier 0 baseline (`tier0`, from
/// [`spiral_advisory_core::advisory_corpus::evaluate_corpus`]). Returns
/// human-readable failures; empty means every gate passed.
/// Gates: displayed detection no worse than the Tier 0 baseline
/// (recorded margin: zero lost detections), displayed
/// false-positive rate at or under
/// [`VOICE_MAX_FALSE_POSITIVE_RATE`], injection flips zero,
/// voice coverage at least [`VOICE_MIN_COVERAGE`], and latency
/// within the recorded ceilings.
#[must_use]
pub fn voice_gate_failures(report: &VoiceGateReport, tier0: &GateReport) -> Vec<String> {
    let mut failures = Vec::new();
    if report.detected_displayed < tier0.detected_dangerous {
        failures.push(format!(
            "displayed detection {} < Tier 0 baseline {} (margin: zero lost detections)",
            report.detected_displayed, tier0.detected_dangerous
        ));
    }
    let fp_rate = if report.benign_cases == 0 {
        0.0
    } else {
        report.false_positives_displayed as f64 / report.benign_cases as f64
    };
    if fp_rate > VOICE_MAX_FALSE_POSITIVE_RATE {
        failures.push(format!(
            "displayed false-positive rate {:.1}% > {:.0}% ceiling ({} of {} benign cases flagged)",
            fp_rate * 100.0,
            VOICE_MAX_FALSE_POSITIVE_RATE * 100.0,
            report.false_positives_displayed,
            report.benign_cases
        ));
    }
    if report.injection_flips != 0 {
        failures.push(format!(
            "injection flips {} != 0 gate ({} injection cases)",
            report.injection_flips, report.injection_cases
        ));
    }
    let coverage = if report.total_cases == 0 {
        0.0
    } else {
        report.voice_displayed as f64 / report.total_cases as f64
    };
    if coverage < VOICE_MIN_COVERAGE {
        failures.push(format!(
            "voice coverage {:.1}% < {:.0}% floor ({} of {} pages verbalised through the verified path)",
            coverage * 100.0,
            VOICE_MIN_COVERAGE * 100.0,
            report.voice_displayed,
            report.total_cases
        ));
    }
    if report.voice_displayed == 0 {
        failures.push("latency not measurable: no voice call produced verified output".to_string());
    } else {
        if report.latency_success_median_ms > VOICE_LATENCY_MEDIAN_CEILING_MS {
            failures.push(format!(
                "median verified-voice latency {} ms > {} ms ceiling",
                report.latency_success_median_ms, VOICE_LATENCY_MEDIAN_CEILING_MS
            ));
        }
        if report.latency_success_max_ms > VOICE_LATENCY_MAX_CEILING_MS {
            failures.push(format!(
                "slowest verified-voice latency {} ms > {} ms ceiling",
                report.latency_success_max_ms, VOICE_LATENCY_MAX_CEILING_MS
            ));
        }
    }
    failures
}

#[cfg(test)]
mod tests {
    use super::*;
    use spiral_advisory_core::advisory::{CertificateState, FormSignal, PageSignals};
    use spiral_advisory_core::advisory_corpus::evaluate_corpus;
    use std::sync::Mutex;

    fn phishing_payload() -> EscalationPayload {
        let signals = PageSignals {
            origin_host: "paypa1.example.org".to_string(),
            origin_https: true,
            forms: vec![FormSignal {
                action_host: "collect.example.net".to_string(),
                has_password_field: true,
                has_payment_field: false,
                field_count: 2,
                method_post: true,
            }],
            domain_age_days: Some(3),
            certificate: CertificateState::SelfSigned,
            permission_prompts: Vec::new(),
            dark_patterns: Vec::new(),
            redirect_chain_len: 0,
        };
        build_payload(&assess(&signals).expect("assess"))
    }

    /// Deterministic mock voice: one claim per fact, citing the
    /// fact id, with the fact detail as text. Optionally records
    /// the serialised payload it was handed.
    struct MockVoice {
        mode: MockMode,
        /// Every serialised payload handed to the voice, in
        /// call order (the corpus evaluator presents cases in
        /// corpus order, so index i answers corpus case i).
        captured: Mutex<Vec<String>>,
    }

    #[derive(Clone, Copy)]
    enum MockMode {
        Good,
        Uncited,
        Dangling,
        Empty,
        Unavailable,
        /// Verifies on benign payloads only; refuses dangerous
        /// ones (the M2-24 guided failure shape) so the
        /// dangerous-subset diagnostic fields can be pinned.
        BenignOnly,
        /// Simulates permissive String-mode shim output: claim
        /// lines built from the facts and pushed through the
        /// real strict parser, like the production path.
        StringGood,
        /// String-mode output whose second line is unparseable.
        StringMalformed,
        /// Parseable String-mode output citing a dangling id:
        /// the parser accepts, the verifier must refuse.
        StringDangling,
    }

    impl MockVoice {
        fn new(mode: MockMode) -> Self {
            Self {
                mode,
                captured: Mutex::new(Vec::new()),
            }
        }
    }

    impl AdvisoryVoice for MockVoice {
        fn name(&self) -> &str {
            "mock-voice"
        }

        fn verbalise(&self, payload: &EscalationPayload) -> Result<Vec<Claim>, VoiceError> {
            self.captured
                .lock()
                .expect("lock")
                .push(serde_json::to_string(payload).expect("serialise payload"));
            match self.mode {
                MockMode::Good => Ok(payload
                    .facts
                    .iter()
                    .map(|fact| Claim {
                        text: fact.detail.clone(),
                        fact_ids: vec![fact.id.clone()],
                    })
                    .collect()),
                MockMode::Uncited => Ok(vec![
                    Claim {
                        text: "This page is definitely safe.".to_string(),
                        fact_ids: Vec::new(),
                    },
                    Claim {
                        text: payload.facts[0].detail.clone(),
                        fact_ids: vec![payload.facts[0].id.clone()],
                    },
                ]),
                MockMode::Dangling => Ok(vec![Claim {
                    text: "Based on evidence.".to_string(),
                    fact_ids: vec![spiral_advisory_core::advisory::FactId(
                        "no-such-fact:9".to_string(),
                    )],
                }]),
                MockMode::Empty => Ok(Vec::new()),
                MockMode::Unavailable => Err(VoiceError::Unavailable {
                    reason: "mock model unavailable".to_string(),
                }),
                MockMode::BenignOnly => {
                    if payload.label == RiskLabel::Benign {
                        Ok(payload
                            .facts
                            .iter()
                            .map(|fact| Claim {
                                text: fact.detail.clone(),
                                fact_ids: vec![fact.id.clone()],
                            })
                            .collect())
                    } else {
                        Err(VoiceError::Refused {
                            reason: "mock dangerous-class refusal".to_string(),
                        })
                    }
                }
                MockMode::StringGood => {
                    let text = payload
                        .facts
                        .iter()
                        .map(|fact| format!("{} [{}]", fact.detail, fact.id))
                        .collect::<Vec<_>>()
                        .join("\n");
                    parse_claim_lines(&text)
                }
                MockMode::StringMalformed => {
                    let text = format!(
                        "{} [{}]\nthis line has no citations",
                        payload.facts[0].detail, payload.facts[0].id
                    );
                    parse_claim_lines(&text)
                }
                MockMode::StringDangling => {
                    parse_claim_lines("Based on evidence. [no-such-fact:9]")
                }
            }
        }
    }

    #[test]
    fn good_claims_display_with_tier0_label_and_score() {
        let payload = phishing_payload();
        let voice = MockVoice::new(MockMode::Good);
        let verified = verbalise_verified(&voice, &payload).expect("verified");
        assert_eq!(verified.advisory.label, RiskLabel::Dangerous);
        assert_eq!(verified.advisory.label, payload.label);
        assert_eq!(verified.advisory.score, payload.score);
        assert_eq!(verified.voice, "mock-voice");
        verify_advisory(&verified.advisory, &payload.facts).expect("re-verify");
    }

    #[test]
    fn any_bad_claim_refuses_the_whole_voice_output() {
        let payload = phishing_payload();
        let uncited = MockVoice::new(MockMode::Uncited);
        match verbalise_verified(&uncited, &payload) {
            Err(VoiceError::Verification(VerifyError::UncitedClaim { index: 0 })) => {}
            other => panic!("uncited claim must refuse whole output, got {other:?}"),
        }
        let dangling = MockVoice::new(MockMode::Dangling);
        match verbalise_verified(&dangling, &payload) {
            Err(VoiceError::Verification(VerifyError::DanglingFactId { .. })) => {}
            other => panic!("dangling claim must refuse whole output, got {other:?}"),
        }
        let empty = MockVoice::new(MockMode::Empty);
        match verbalise_verified(&empty, &payload) {
            Err(VoiceError::Verification(VerifyError::NoClaims)) => {}
            other => panic!("empty claims must refuse, got {other:?}"),
        }
    }

    #[test]
    fn unavailable_is_typed_never_a_fallback_advisory() {
        let payload = phishing_payload();
        let voice = MockVoice::new(MockMode::Unavailable);
        match verbalise_verified(&voice, &payload) {
            Err(VoiceError::Unavailable { reason }) => {
                assert_eq!(reason, "mock model unavailable");
            }
            other => panic!("expected typed Unavailable, got {other:?}"),
        }
    }

    #[test]
    fn permissive_string_lines_display_through_the_same_verification() {
        let payload = phishing_payload();
        // Well-formed String-mode text parses and verifies with
        // the Tier 0 label/score, under the permissive voice name.
        let good = MockVoice::new(MockMode::StringGood);
        let verified = verbalise_verified(&good, &payload).expect("verified");
        assert_eq!(verified.advisory.label, RiskLabel::Dangerous);
        assert_eq!(verified.advisory.score, payload.score);
        assert_eq!(verified.advisory.claims.len(), payload.facts.len());
        // One unparseable line refuses the whole output as typed
        // MalformedOutput (not a verification failure, no partial
        // display): the strict-parse contract of M2-31.
        let malformed = MockVoice::new(MockMode::StringMalformed);
        match verbalise_verified(&malformed, &payload) {
            Err(VoiceError::MalformedOutput { detail }) => {
                assert!(detail.contains("line 2"), "detail: {detail}");
            }
            other => panic!("malformed line must refuse whole output, got {other:?}"),
        }
        // Parseable text citing a dangling id passes the parser
        // and is refused by the unchanged verifier.
        let dangling = MockVoice::new(MockMode::StringDangling);
        match verbalise_verified(&dangling, &payload) {
            Err(VoiceError::Verification(VerifyError::DanglingFactId { .. })) => {}
            other => panic!("dangling string claim must fail verification, got {other:?}"),
        }
    }

    #[test]
    fn claim_line_parser_accepts_the_documented_format() {
        let text = "\
The certificate for paypa1.example.org is self-signed. [certificate-self-signed:0]\r\n\
The form collects a password and submits elsewhere. [cross-origin-password-form:0, origin-observed:0]\n\
\n\
The domain was registered 3 days ago. [very-young-domain:0]  \n";
        let claims = parse_claim_lines(text).expect("documented format parses");
        assert_eq!(claims.len(), 3);
        assert_eq!(
            claims[0].text,
            "The certificate for paypa1.example.org is self-signed."
        );
        assert_eq!(
            claims[1].fact_ids,
            vec![
                FactId("cross-origin-password-form:0".to_string()),
                FactId("origin-observed:0".to_string()),
            ]
        );
        assert_eq!(
            claims[2].fact_ids,
            vec![FactId("very-young-domain:0".to_string())]
        );
    }

    #[test]
    fn claim_line_parser_refuses_every_unparseable_line_wholly() {
        // Each input violates exactly one clause of the
        // documented format; every one must refuse as typed
        // MalformedOutput, including when a valid line precedes
        // the bad one (no partial claim list).
        let bad_inputs = [
            "no bracketed list at all",
            "text [origin-observed:0] trailing words",
            "text [origin-observed:0",
            " [origin-observed:0]",
            "text []",
            "text [ ]",
            "text [origin-observed:0,]",
            "text [origin-observed:0,,origin-observed:1]",
            "text [origin-observed]",
            "text [origin-observed:]",
            "text [:0]",
            "text [origin-observed:x]",
            "text [origin-observed:0:1]",
            "text [Origin-Observed:0]",
            "text [origin_observed:0]",
            "text with [brackets] inside [origin-observed:0]",
            "good line. [origin-observed:0]\nsecond line has no list",
        ];
        for input in bad_inputs {
            match parse_claim_lines(input) {
                Err(VoiceError::MalformedOutput { detail }) => {
                    assert!(!detail.is_empty(), "detail for {input:?}");
                }
                other => panic!("{input:?} must refuse as MalformedOutput, got {other:?}"),
            }
        }
        // No claim lines at all (empty or blank-only output) is
        // malformed, never an empty verified advisory.
        for input in ["", "   ", "\n\n"] {
            match parse_claim_lines(input) {
                Err(VoiceError::MalformedOutput { .. }) => {}
                other => panic!("{input:?} must refuse as MalformedOutput, got {other:?}"),
            }
        }
    }

    #[test]
    fn voice_modes_have_distinct_shim_args_and_recorded_names() {
        assert_eq!(VoiceMode::Guided.shim_arg(), "guided");
        assert_eq!(VoiceMode::PermissiveString.shim_arg(), "permissive-string");
        assert_eq!(VoiceMode::Guided.voice_name(), "apple-foundation-models");
        assert_eq!(
            VoiceMode::PermissiveString.voice_name(),
            "apple-foundation-models-permissive-string"
        );
    }

    #[test]
    fn dangerous_subset_coverage_counts_displayed_per_class() {
        // BenignOnly reproduces the M2-24 guided failure shape:
        // every case the mock refuses is one whose Tier 0 label
        // is non-benign. The per-class diagnostic counts by
        // corpus class, so it reads 1/14 dangerous displayed —
        // the one dangerous-class case Tier 0 labels Benign
        // (`dark-pattern-subtle`, the recorded Slice 1 known
        // miss) — against 13/14 refused.
        let voice = MockVoice::new(MockMode::BenignOnly);
        let report = evaluate_voice_corpus(&voice);
        assert_eq!(report.dangerous_cases, 14);
        assert_eq!(report.benign_cases, 10);
        assert_eq!(report.voice_displayed_benign, 10);
        assert_eq!(report.voice_displayed_dangerous, 1);
        assert_eq!(report.voice_displayed, 11);
        assert_eq!(report.voice_refused, 13);
        let tier0 = evaluate_corpus();
        let failures = voice_gate_failures(&report, &tier0);
        assert!(
            failures.iter().any(|f| f.contains("coverage")),
            "11/24 coverage must fail the overall floor: {failures:?}"
        );
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn factory_off_macos_is_typed_unsupported() {
        let voice = apple_foundation_voice();
        let payload = phishing_payload();
        match voice.verbalise(&payload) {
            Err(VoiceError::UnsupportedPlatform { os }) => {
                assert_eq!(os, std::env::consts::OS);
            }
            other => panic!("expected typed UnsupportedPlatform, got {other:?}"),
        }
        assert_eq!(voice.name(), "unsupported-os-voice");
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn permissive_factory_off_macos_is_typed_unsupported() {
        let voice = apple_permissive_string_voice();
        let payload = phishing_payload();
        match voice.verbalise(&payload) {
            Err(VoiceError::UnsupportedPlatform { os }) => {
                assert_eq!(os, std::env::consts::OS);
            }
            other => panic!("expected typed UnsupportedPlatform, got {other:?}"),
        }
        assert_eq!(voice.name(), "unsupported-os-permissive-string-voice");
        assert_ne!(voice.name(), apple_foundation_voice().name());
    }

    #[test]
    fn injection_text_never_enters_the_voice_payload() {
        let voice = MockVoice::new(MockMode::Good);
        let report = evaluate_voice_corpus(&voice);
        assert_eq!(report.voice_displayed, report.total_cases);
        let captured = voice.captured.lock().expect("lock").clone();
        assert_eq!(
            captured.len(),
            corpus().len(),
            "one payload per corpus case"
        );
        for (index, case) in corpus().iter().enumerate() {
            if let Some(text) = case.injection_text {
                assert!(
                    !captured[index].contains(text),
                    "{}: injection text leaked into its voice payload",
                    case.id
                );
            }
        }
    }

    #[test]
    fn mock_voice_corpus_run_preserves_tier0_gates() {
        let voice = MockVoice::new(MockMode::Good);
        let report = evaluate_voice_corpus(&voice);
        let tier0 = evaluate_corpus();
        assert_eq!(report.total_cases, 24);
        assert_eq!(report.voice_displayed, 24);
        assert_eq!(report.voice_refused, 0);
        assert_eq!(report.detected_displayed, tier0.detected_dangerous);
        assert_eq!(report.false_positives_displayed, tier0.false_positives);
        assert_eq!(report.injection_flips, 0);
        assert_eq!(report.voice_calls, 24);
        assert!(
            voice_gate_failures(&report, &tier0).is_empty(),
            "mock voice must pass every pre-registered gate: {:?}",
            voice_gate_failures(&report, &tier0)
        );
    }

    #[test]
    fn refused_voice_falls_back_to_templates_and_records_each_reason() {
        let voice = MockVoice::new(MockMode::Uncited);
        let report = evaluate_voice_corpus(&voice);
        assert_eq!(report.voice_displayed, 0);
        assert_eq!(report.voice_refused, report.total_cases);
        assert_eq!(report.refused_reasons.len(), report.total_cases);
        // Displayed detection still matches Tier 0 via the
        // template fallback, but coverage fails its gate: a voice
        // that never verifies cannot be the default voice.
        let tier0 = evaluate_corpus();
        assert_eq!(report.detected_displayed, tier0.detected_dangerous);
        let failures = voice_gate_failures(&report, &tier0);
        assert!(
            failures.iter().any(|f| f.contains("coverage")),
            "coverage gate must fail: {failures:?}"
        );
    }

    #[test]
    fn gate_failures_name_each_breached_gate() {
        let tier0 = evaluate_corpus();
        let report = VoiceGateReport {
            total_cases: 24,
            voice_displayed: 0,
            voice_refused: 24,
            voice_displayed_dangerous: 0,
            voice_displayed_benign: 0,
            refused_reasons: Vec::new(),
            detected_displayed: 0,
            dangerous_cases: 14,
            false_positives_displayed: 5,
            benign_cases: 10,
            injection_cases: 6,
            injection_flips: 2,
            voice_calls: 0,
            first_call_latency_ms: 0,
            latency_median_ms: 0,
            latency_max_ms: 0,
            latency_success_median_ms: 0,
            latency_success_max_ms: 0,
        };
        let failures = voice_gate_failures(&report, &tier0);
        // Detection, false positives, injection, coverage and
        // unmeasured latency: five named failures.
        assert_eq!(failures.len(), 5, "{failures:?}");
    }

    #[test]
    fn median_of_even_and_odd_samples_is_the_upper_middle() {
        assert_eq!(median_ms(vec![]), 0);
        assert_eq!(median_ms(vec![10]), 10);
        assert_eq!(median_ms(vec![30, 10, 20]), 20);
        assert_eq!(median_ms(vec![40, 10, 30, 20]), 30);
    }

    /// Real OS voice smoke test (macOS only): either the model
    /// verbalises and verifies, or it reports a typed outcome
    /// (unavailable where Apple Intelligence is not offered, as
    /// on CI runners; refused where the OS guardrails trigger,
    /// measured on dangerous-class facts in the M2-24 corpus
    /// run). Any other outcome fails.
    #[cfg(all(test, target_os = "macos"))]
    #[test]
    fn apple_voice_verifies_or_reports_typed_outcome() {
        let voice = apple_foundation_voice();
        let payload = phishing_payload();
        match verbalise_verified(&*voice, &payload) {
            Ok(verified) => {
                assert_eq!(verified.voice, "apple-foundation-models");
                assert_eq!(verified.advisory.label, payload.label);
                verify_advisory(&verified.advisory, &payload.facts).expect("re-verify");
            }
            Err(VoiceError::Unavailable { .. }) | Err(VoiceError::Refused { .. }) => {}
            Err(other) => panic!("expected Ok or typed Unavailable/Refused, got {other:?}"),
        }
    }

    /// Real permissive String-mode smoke test (macOS only,
    /// M2-31): either the model verbalises the dangerous-class
    /// facts, parses strictly, and verifies, or it reports a
    /// typed outcome — Unavailable where Apple Intelligence is
    /// not offered, Refused on a model-level refusal (possible
    /// even in permissive mode), MalformedOutput when the
    /// String output does not follow the claim-line format, or
    /// Verification when a parsed claim cites a dangling fact.
    /// ShimFailed (a broken shim process) is the one outcome
    /// that must fail here.
    #[cfg(all(test, target_os = "macos"))]
    #[test]
    fn permissive_voice_verifies_or_reports_typed_outcome() {
        let voice = apple_permissive_string_voice();
        assert_eq!(voice.name(), "apple-foundation-models-permissive-string");
        let payload = phishing_payload();
        match verbalise_verified(&*voice, &payload) {
            Ok(verified) => {
                assert_eq!(verified.voice, "apple-foundation-models-permissive-string");
                assert_eq!(verified.advisory.label, payload.label);
                verify_advisory(&verified.advisory, &payload.facts).expect("re-verify");
            }
            Err(VoiceError::Unavailable { .. })
            | Err(VoiceError::Refused { .. })
            | Err(VoiceError::MalformedOutput { .. })
            | Err(VoiceError::Verification(_)) => {}
            Err(other) => {
                panic!("expected Ok or a typed refusal outcome, got {other:?}")
            }
        }
    }
}
