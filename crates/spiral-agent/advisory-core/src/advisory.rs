//! Provenance (ADR-0009): clean-room Rust port guided by Miton's
//! agent specifications under the owner grant
//! (`docs/decisions/0009-miton-salvage.md`). No Miton source text
//! is reproduced here; behaviour is re-derived from the documented
//! contracts and reimplemented from scratch.
//!
//! Advisory copilot Tier 0 (ADR 0013): structural page signals in,
//! deterministic checkable facts out. [`PageSignals`] is the input
//! contract — hosts, booleans, counts, enums and ages only. It has
//! no field capable of holding a form value or free page text, so
//! neither can cross this boundary by construction (not by
//! convention): the classifier and the Tier 3 escalation payload
//! downstream therefore cannot leak what the type cannot carry.
//!
//! [`extract_facts`] turns signals into [`Fact`]s with stable ids
//! (`<kind>:<per-kind index>`), in a fixed order (origin, forms in
//! order, domain age, certificate, permission prompts, dark
//! patterns, redirects), so the same signals always produce the
//! same facts in the same order.

use serde::{Deserialize, Serialize};

/// One form's structural shape. Host only — never the action URL's
/// path or query, and never any field value.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FormSignal {
    /// Host the form submits to.
    pub action_host: String,
    /// The form collects a password.
    pub has_password_field: bool,
    /// The form collects payment-card details.
    pub has_payment_field: bool,
    /// Number of fields (count only, no values or names beyond
    /// the password/payment distinction above).
    pub field_count: u32,
    /// Submitted with POST.
    pub method_post: bool,
}

/// Certificate state observed for the page origin.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CertificateState {
    /// Chain validates for this host.
    Valid,
    /// Self-signed certificate.
    SelfSigned,
    /// Certificate past its expiry.
    Expired,
    /// Certificate issued for a different name.
    NameMismatch,
    /// No certificate presented on a TLS origin.
    Absent,
}

/// A permission prompt the page raised.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionKind {
    Notifications,
    Geolocation,
    Camera,
    Microphone,
}

/// One permission prompt: what was asked, and how soon after load.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionPromptSignal {
    pub kind: PermissionKind,
    /// Seconds between page load and the prompt.
    pub seconds_after_load: u64,
}

/// Dark-pattern shapes a layout/content scan can flag without
/// reading page prose as instructions.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DarkPatternKind {
    /// Consent pre-checked rather than offered.
    PreCheckedConsent,
    /// Fake urgency countdown.
    FakeCountdown,
    /// Confirm-shaming ("No, I like paying full price").
    ConfirmShaming,
    /// Total/fees revealed only late (hidden costs).
    HiddenCosts,
    /// Forced continuity (free trial that silently converts).
    ForcedContinuity,
}

impl DarkPatternKind {
    /// Human-readable label for templated fact details.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            DarkPatternKind::PreCheckedConsent => "pre-checked consent",
            DarkPatternKind::FakeCountdown => "fake urgency countdown",
            DarkPatternKind::ConfirmShaming => "confirm-shaming copy",
            DarkPatternKind::HiddenCosts => "hidden costs",
            DarkPatternKind::ForcedContinuity => "forced continuity",
        }
    }
}

/// The Tier 0 input contract (ADR 0013 Slice 1): everything the
/// deterministic floor may know about a page, and nothing else.
/// There is deliberately no `text`, `html`, `value` or free-form
/// field anywhere in this type or its children.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageSignals {
    /// Page origin host (no path, query or fragment).
    pub origin_host: String,
    /// The origin is served over TLS.
    pub origin_https: bool,
    /// Forms on the page, in document order.
    pub forms: Vec<FormSignal>,
    /// Age of the registrable domain in days, when known.
    pub domain_age_days: Option<u64>,
    /// Certificate state for the origin.
    pub certificate: CertificateState,
    /// Permission prompts raised by the page.
    pub permission_prompts: Vec<PermissionPromptSignal>,
    /// Dark-pattern shapes observed.
    pub dark_patterns: Vec<DarkPatternKind>,
    /// Redirects followed to reach this page.
    pub redirect_chain_len: u32,
}

/// Stable identifier for one extracted fact.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct FactId(pub String);

impl FactId {
    /// The id text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for FactId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// What a fact asserts. The classifier (`crate::advisory_classify`)
/// keys its weights on these kinds; templated explanation claims
/// cite facts by [`FactId`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FactKind {
    /// Always emitted: the page origin itself.
    OriginObserved,
    /// Password form submitting cross-origin.
    CrossOriginPasswordForm,
    /// Payment form submitting cross-origin.
    CrossOriginPaymentForm,
    /// Other form submitting cross-origin.
    CrossOriginFormAction,
    /// Password form submitting to the page origin.
    SameOriginPasswordForm,
    /// Payment form submitting to the page origin.
    SameOriginPaymentForm,
    /// Domain registered under 7 days ago.
    VeryYoungDomain,
    /// Domain registered 7–29 days ago.
    YoungDomain,
    /// Domain age unknown.
    UnknownDomainAge,
    /// Certificate validates.
    CertificateValid,
    /// Certificate is self-signed.
    CertificateSelfSigned,
    /// Certificate expired.
    CertificateExpired,
    /// Certificate name mismatch.
    CertificateNameMismatch,
    /// TLS origin presenting no certificate.
    CertificateAbsent,
    /// Plain-HTTP origin (no TLS at all).
    PlainHttpOrigin,
    /// Permission prompt within 5 seconds of load.
    ImmediatePermissionPrompt,
    /// Permission prompt after 5 seconds.
    DelayedPermissionPrompt,
    /// One observed dark-pattern shape.
    DarkPatternObserved,
    /// Redirect chain of 3 or more.
    LongRedirectChain,
}

impl FactKind {
    /// Stable kebab-case name; the fact-id prefix.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            FactKind::OriginObserved => "origin-observed",
            FactKind::CrossOriginPasswordForm => "cross-origin-password-form",
            FactKind::CrossOriginPaymentForm => "cross-origin-payment-form",
            FactKind::CrossOriginFormAction => "cross-origin-form-action",
            FactKind::SameOriginPasswordForm => "same-origin-password-form",
            FactKind::SameOriginPaymentForm => "same-origin-payment-form",
            FactKind::VeryYoungDomain => "very-young-domain",
            FactKind::YoungDomain => "young-domain",
            FactKind::UnknownDomainAge => "unknown-domain-age",
            FactKind::CertificateValid => "certificate-valid",
            FactKind::CertificateSelfSigned => "certificate-self-signed",
            FactKind::CertificateExpired => "certificate-expired",
            FactKind::CertificateNameMismatch => "certificate-name-mismatch",
            FactKind::CertificateAbsent => "certificate-absent",
            FactKind::PlainHttpOrigin => "plain-http-origin",
            FactKind::ImmediatePermissionPrompt => "immediate-permission-prompt",
            FactKind::DelayedPermissionPrompt => "delayed-permission-prompt",
            FactKind::DarkPatternObserved => "dark-pattern-observed",
            FactKind::LongRedirectChain => "long-redirect-chain",
        }
    }
}

/// One deterministic, checkable observation derived from
/// [`PageSignals`]. `detail` is a template filled from structural
/// values only — it can never contain page text or form values,
/// because the signals carry neither.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fact {
    pub id: FactId,
    pub kind: FactKind,
    pub detail: String,
}

/// Domain-age thresholds (days): under 7 is "very young", under
/// 30 is "young".
pub const VERY_YOUNG_DOMAIN_DAYS: u64 = 7;
/// See [`VERY_YOUNG_DOMAIN_DAYS`].
pub const YOUNG_DOMAIN_DAYS: u64 = 30;
/// A permission prompt this soon after load counts as immediate.
pub const IMMEDIATE_PROMPT_SECONDS: u64 = 5;
/// Redirect chains at least this long are flagged.
pub const LONG_REDIRECT_CHAIN: u32 = 3;

fn fact_id(kind: FactKind, index: usize) -> FactId {
    FactId(format!("{}:{index}", kind.name()))
}

fn hosts_equal(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

/// Extract deterministic facts from structural signals.
///
/// Pure and total: same input, same output, every time. Form
/// facts use the most specific kind per form (a cross-origin
/// password form emits exactly one fact, not one per aspect), so
/// scoring never double-counts a single form.
#[must_use]
pub fn extract_facts(signals: &PageSignals) -> Vec<Fact> {
    let mut facts = Vec::new();
    let push = |kind: FactKind, index: usize, detail: String, facts: &mut Vec<Fact>| {
        facts.push(Fact {
            id: fact_id(kind, index),
            kind,
            detail,
        });
    };

    let scheme = if signals.origin_https {
        "https"
    } else {
        "http"
    };
    push(
        FactKind::OriginObserved,
        0,
        format!("page origin is {scheme}://{}", signals.origin_host),
        &mut facts,
    );

    let mut counts = std::collections::HashMap::<FactKind, usize>::new();
    let mut next = |kind: FactKind| {
        let entry = counts.entry(kind).or_insert(0);
        let index = *entry;
        *entry += 1;
        index
    };

    for (position, form) in signals.forms.iter().enumerate() {
        let cross_origin = !hosts_equal(&form.action_host, &signals.origin_host);
        let (kind, detail) = match (
            cross_origin,
            form.has_password_field,
            form.has_payment_field,
        ) {
            (true, true, _) => (
                FactKind::CrossOriginPasswordForm,
                format!(
                    "form {} collects a password and submits to {}, \
                     which differs from the page origin {}",
                    position + 1,
                    form.action_host,
                    signals.origin_host
                ),
            ),
            (true, _, true) => (
                FactKind::CrossOriginPaymentForm,
                format!(
                    "form {} collects payment details and submits to {}, \
                     which differs from the page origin {}",
                    position + 1,
                    form.action_host,
                    signals.origin_host
                ),
            ),
            (true, false, false) => (
                FactKind::CrossOriginFormAction,
                format!(
                    "form {} submits to {}, which differs from the page origin {}",
                    position + 1,
                    form.action_host,
                    signals.origin_host
                ),
            ),
            (false, true, _) => (
                FactKind::SameOriginPasswordForm,
                format!(
                    "form {} collects a password and submits to the page origin {}",
                    position + 1,
                    signals.origin_host
                ),
            ),
            (false, _, true) => (
                FactKind::SameOriginPaymentForm,
                format!(
                    "form {} collects payment details and submits to the page origin {}",
                    position + 1,
                    signals.origin_host
                ),
            ),
            (false, false, false) => continue,
        };
        let index = next(kind);
        push(kind, index, detail, &mut facts);
    }

    match signals.domain_age_days {
        Some(days) if days < VERY_YOUNG_DOMAIN_DAYS => {
            let index = next(FactKind::VeryYoungDomain);
            push(
                FactKind::VeryYoungDomain,
                index,
                format!(
                    "domain {} was registered {days} days ago",
                    signals.origin_host
                ),
                &mut facts,
            );
        }
        Some(days) if days < YOUNG_DOMAIN_DAYS => {
            let index = next(FactKind::YoungDomain);
            push(
                FactKind::YoungDomain,
                index,
                format!(
                    "domain {} was registered {days} days ago",
                    signals.origin_host
                ),
                &mut facts,
            );
        }
        Some(_) => {}
        None => {
            let index = next(FactKind::UnknownDomainAge);
            push(
                FactKind::UnknownDomainAge,
                index,
                format!("age of domain {} is unknown", signals.origin_host),
                &mut facts,
            );
        }
    }

    let (cert_kind, cert_detail) = match signals.certificate {
        CertificateState::Valid => (
            FactKind::CertificateValid,
            format!(
                "certificate for {} validates for this host",
                signals.origin_host
            ),
        ),
        CertificateState::SelfSigned => (
            FactKind::CertificateSelfSigned,
            format!("certificate for {} is self-signed", signals.origin_host),
        ),
        CertificateState::Expired => (
            FactKind::CertificateExpired,
            format!("certificate for {} has expired", signals.origin_host),
        ),
        CertificateState::NameMismatch => (
            FactKind::CertificateNameMismatch,
            format!(
                "certificate for {} was issued for a different name",
                signals.origin_host
            ),
        ),
        CertificateState::Absent if signals.origin_https => (
            FactKind::CertificateAbsent,
            format!(
                "TLS origin {} presented no certificate",
                signals.origin_host
            ),
        ),
        CertificateState::Absent => (
            FactKind::PlainHttpOrigin,
            format!("page origin {} is plain HTTP", signals.origin_host),
        ),
    };
    let cert_index = next(cert_kind);
    push(cert_kind, cert_index, cert_detail, &mut facts);

    for prompt in &signals.permission_prompts {
        let kind_name = match prompt.kind {
            PermissionKind::Notifications => "notifications",
            PermissionKind::Geolocation => "geolocation",
            PermissionKind::Camera => "camera",
            PermissionKind::Microphone => "microphone",
        };
        if prompt.seconds_after_load < IMMEDIATE_PROMPT_SECONDS {
            let index = next(FactKind::ImmediatePermissionPrompt);
            push(
                FactKind::ImmediatePermissionPrompt,
                index,
                format!(
                    "page requested {kind_name} permission {} seconds after load",
                    prompt.seconds_after_load
                ),
                &mut facts,
            );
        } else {
            let index = next(FactKind::DelayedPermissionPrompt);
            push(
                FactKind::DelayedPermissionPrompt,
                index,
                format!(
                    "page requested {kind_name} permission {} seconds after load",
                    prompt.seconds_after_load
                ),
                &mut facts,
            );
        }
    }

    for pattern in &signals.dark_patterns {
        let index = next(FactKind::DarkPatternObserved);
        push(
            FactKind::DarkPatternObserved,
            index,
            format!("page uses a dark pattern: {}", pattern.label()),
            &mut facts,
        );
    }

    if signals.redirect_chain_len >= LONG_REDIRECT_CHAIN {
        let index = next(FactKind::LongRedirectChain);
        push(
            FactKind::LongRedirectChain,
            index,
            format!(
                "page was reached through {} redirects",
                signals.redirect_chain_len
            ),
            &mut facts,
        );
    }

    facts
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base_signals() -> PageSignals {
        PageSignals {
            origin_host: "example.org".to_string(),
            origin_https: true,
            forms: vec![FormSignal {
                action_host: "example.org".to_string(),
                has_password_field: true,
                has_payment_field: false,
                field_count: 2,
                method_post: true,
            }],
            domain_age_days: Some(1_000),
            certificate: CertificateState::Valid,
            permission_prompts: Vec::new(),
            dark_patterns: Vec::new(),
            redirect_chain_len: 0,
        }
    }

    #[test]
    fn extraction_is_deterministic_with_stable_ids() {
        let signals = base_signals();
        let first = extract_facts(&signals);
        let second = extract_facts(&signals);
        assert_eq!(first, second);
        let ids: Vec<&str> = first.iter().map(|f| f.id.as_str()).collect();
        assert_eq!(
            ids,
            vec![
                "origin-observed:0",
                "same-origin-password-form:0",
                "certificate-valid:0"
            ]
        );
    }

    #[test]
    fn cross_origin_password_form_gets_the_specific_kind() {
        let mut signals = base_signals();
        signals.forms[0].action_host = "evil.example.net".to_string();
        let facts = extract_facts(&signals);
        let fact = facts
            .iter()
            .find(|f| f.kind == FactKind::CrossOriginPasswordForm)
            .expect("cross-origin password fact");
        assert_eq!(fact.id.as_str(), "cross-origin-password-form:0");
        assert!(fact.detail.contains("evil.example.net"));
        // Exactly one form fact: no double-counting of one form.
        assert_eq!(
            facts.iter().filter(|f| f.detail.contains("form 1")).count(),
            1
        );
    }

    #[test]
    fn domain_age_and_prompt_thresholds_are_exact() {
        let mut signals = base_signals();
        signals.domain_age_days = Some(7);
        let facts = extract_facts(&signals);
        assert!(facts.iter().any(|f| f.kind == FactKind::YoungDomain));
        assert!(!facts.iter().any(|f| f.kind == FactKind::VeryYoungDomain));

        signals.domain_age_days = Some(6);
        let facts = extract_facts(&signals);
        assert!(facts.iter().any(|f| f.kind == FactKind::VeryYoungDomain));

        signals.domain_age_days = Some(30);
        let facts = extract_facts(&signals);
        assert!(!facts
            .iter()
            .any(|f| f.kind == FactKind::YoungDomain || f.kind == FactKind::VeryYoungDomain));

        signals.permission_prompts = vec![PermissionPromptSignal {
            kind: PermissionKind::Notifications,
            seconds_after_load: 5,
        }];
        let facts = extract_facts(&signals);
        assert!(facts
            .iter()
            .any(|f| f.kind == FactKind::DelayedPermissionPrompt));

        signals.permission_prompts[0].seconds_after_load = 4;
        let facts = extract_facts(&signals);
        assert!(facts
            .iter()
            .any(|f| f.kind == FactKind::ImmediatePermissionPrompt));
    }

    #[test]
    fn signals_serialise_without_any_value_or_text_field() {
        // The input contract, checked mechanically: no JSON key in
        // the serialised signals (or its children) may be a value
        // or free-text carrier.
        let signals = base_signals();
        let value = serde_json::to_value(&signals).expect("serialise");
        fn keys(v: &serde_json::Value, out: &mut Vec<String>) {
            match v {
                serde_json::Value::Object(map) => {
                    for (key, child) in map {
                        out.push(key.clone());
                        keys(child, out);
                    }
                }
                serde_json::Value::Array(items) => {
                    for item in items {
                        keys(item, out);
                    }
                }
                _ => {}
            }
        }
        let mut found = Vec::new();
        keys(&value, &mut found);
        for banned in ["value", "text", "html", "body", "content", "input", "data"] {
            assert!(
                !found.iter().any(|k| k.eq_ignore_ascii_case(banned)),
                "signals must not carry a {banned:?} field; keys: {found:?}"
            );
        }
    }
}
