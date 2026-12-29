//! Signed update manifests (M3-31, ADR 0051).
//!
//! A manifest is a small JSON document: a [`ManifestBody`] plus
//! an Ed25519 signature over the body's canonical JSON encoding
//! (object keys in struct field order, no whitespace — the
//! release signer must produce exactly that encoding; ADR 0051
//! spells the payload out for the external signer). Verification
//! here is authentication only: the caller applies its own
//! version policy (newer, equal or downgrade) and expiry is
//! checked against the caller's clock reading. Nothing in this
//! module fetches, stages or executes anything.

use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use serde::{Deserialize, Serialize};

use super::{UpdateError, MAX_ARTEFACT_BYTES};

/// A release version `major.minor.patch`, compared numerically
/// component by component. Only the plain three-component form
/// release builds carry is accepted; there is no pre-release or
/// build-metadata syntax to smuggle past the comparison.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct UpdateVersion {
    /// Major component.
    pub major: u64,
    /// Minor component.
    pub minor: u64,
    /// Patch component.
    pub patch: u64,
}

impl UpdateVersion {
    /// Parse `major.minor.patch` strictly: three non-empty
    /// decimal components, no sign, no leading `+`, no suffix.
    pub fn parse(text: &str) -> Result<Self, UpdateError> {
        fn component(part: &str) -> Result<u64, UpdateError> {
            if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
                return Err(UpdateError::InvalidManifest(format!(
                    "version component {part:?} is not a plain number"
                )));
            }
            part.parse::<u64>().map_err(|_| {
                UpdateError::InvalidManifest(format!("version component {part:?} overflows"))
            })
        }
        let parts: Vec<&str> = text.split('.').collect();
        if parts.len() != 3 {
            return Err(UpdateError::InvalidManifest(format!(
                "version {text:?} is not major.minor.patch"
            )));
        }
        Ok(Self {
            major: component(parts[0])?,
            minor: component(parts[1])?,
            patch: component(parts[2])?,
        })
    }
}

impl std::fmt::Display for UpdateVersion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// One pinned Ed25519 verifying key. The pinned set is compiled
/// into release builds from the environment at build time (see
/// [`production_pinned_keys`]) and extended at runtime only by
/// signed rotation statements (see [`ManifestBody::rotate_to`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PinnedKey {
    /// Signer identity named in manifests (`key_id`).
    pub key_id: String,
    /// The 32-byte Ed25519 public key.
    pub public_key: [u8; 32],
}

impl PinnedKey {
    /// A pinned key from its hex encoding (64 hex characters).
    pub fn from_hex(key_id: &str, public_key_hex: &str) -> Result<Self, UpdateError> {
        if key_id.trim().is_empty() {
            return Err(UpdateError::BadKey(
                "pinned key with an empty key id".to_string(),
            ));
        }
        let bytes = hex_decode(public_key_hex)
            .map_err(|_| UpdateError::BadKey(format!("key {key_id:?} is not valid hex")))?;
        let len = bytes.len();
        let public_key: [u8; 32] = bytes.try_into().map_err(|_| {
            UpdateError::BadKey(format!(
                "key {key_id:?} is {len} bytes, want a 32-byte Ed25519 key"
            ))
        })?;
        // Reject an undecodable point now, at pinning time,
        // rather than as a mysterious bad signature later.
        VerifyingKey::from_bytes(&public_key)
            .map_err(|_| UpdateError::BadKey(format!("key {key_id:?} is not a valid point")))?;
        Ok(Self {
            key_id: key_id.to_string(),
            public_key,
        })
    }
}

/// The pinned keys compiled into this build, from the
/// `SPIRAL_UPDATE_PINNED_KEYS` environment variable read at
/// compile time: comma-separated `key_id=hex` entries. Release
/// builds set it; ordinary builds leave it unset and the result
/// is an empty set, in which case every check refuses with
/// [`UpdateError::NoPinnedKeys`] — fail closed, never unsigned.
pub fn production_pinned_keys() -> Result<Vec<PinnedKey>, UpdateError> {
    let Some(spec) = option_env!("SPIRAL_UPDATE_PINNED_KEYS") else {
        return Ok(Vec::new());
    };
    let mut keys = Vec::new();
    for entry in spec.split(',') {
        let entry = entry.trim();
        if entry.is_empty() {
            continue;
        }
        let (key_id, public_key_hex) = entry.split_once('=').ok_or_else(|| {
            UpdateError::BadKey(format!("pinned-key entry {entry:?} is not key_id=hex"))
        })?;
        let key = PinnedKey::from_hex(key_id.trim(), public_key_hex.trim())?;
        if keys
            .iter()
            .any(|seen: &PinnedKey| seen.key_id == key.key_id)
        {
            return Err(UpdateError::BadKey(format!(
                "pinned key id {:?} appears twice",
                key.key_id
            )));
        }
        keys.push(key);
    }
    Ok(keys)
}

/// A key-rotation statement carried inside a signed manifest:
/// signed by the *current* pinned key (the signature covers the
/// whole body), it nominates the next key. The checker persists
/// it (ADR 0051) and later manifests may be signed by the new
/// key. A rotation naming an already-pinned id with different
/// key bytes is a conflict and refuses the manifest outright.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rotation {
    /// Key id of the successor key.
    pub key_id: String,
    /// The successor's 32-byte public key, hex-encoded.
    pub public_key_hex: String,
}

/// The signed body of an update manifest. Field order here is
/// the canonical signing order; the external release signer
/// serialises in exactly this order (ADR 0051).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManifestBody {
    /// Release version (`major.minor.patch`).
    pub version: String,
    /// Absolute URL of the artefact archive.
    pub artefact_url: String,
    /// SHA-256 of the artefact bytes, lowercase hex.
    pub artefact_sha256: String,
    /// Exact artefact length in bytes.
    pub artefact_len: u64,
    /// Unix seconds after which this manifest is refused.
    pub expires_at_unix: u64,
    /// Pinned key id that signed this manifest.
    pub key_id: String,
    /// Optional signed key rotation (omitted when absent).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rotate_to: Option<Rotation>,
}

impl ManifestBody {
    /// The parsed release version, or an invalid-manifest error.
    pub fn version(&self) -> Result<UpdateVersion, UpdateError> {
        UpdateVersion::parse(&self.version)
    }

    /// The canonical signing payload: compact JSON of the body
    /// in struct field order.
    pub fn signing_payload(&self) -> Result<Vec<u8>, UpdateError> {
        serde_json::to_vec(self)
            .map_err(|err| UpdateError::InvalidManifest(format!("cannot serialise body: {err}")))
    }
}

/// A manifest document on the wire: body plus hex signature.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SignedManifest {
    body: ManifestBody,
    signature: String,
}

/// A manifest that passed authentication and structural checks.
/// The embedded rotation, when present and new, is returned for
/// the caller to persist; version *policy* (newer than the
/// installed build) is the caller's decision.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifiedManifest {
    /// The authenticated manifest body.
    pub body: ManifestBody,
    /// A verified, not-yet-pinned successor key, if the body
    /// carried a rotation statement.
    pub rotation: Option<PinnedKey>,
}

/// Authenticate `bytes` against the pinned key set.
///
/// Order is deliberate and every failure refuses: parse strictly
/// (unknown fields refused) → an empty pinned set refuses →
/// the named signer must be pinned → the Ed25519 signature over
/// the canonical body must verify → the manifest must be
/// unexpired at `now_unix` → the artefact digest, length and
/// URL must be structurally sound → a rotation statement must
/// not contradict the pinned set.
pub fn verify_manifest(
    bytes: &[u8],
    pinned: &[PinnedKey],
    now_unix: u64,
) -> Result<VerifiedManifest, UpdateError> {
    let signed: SignedManifest = serde_json::from_slice(bytes)
        .map_err(|err| UpdateError::InvalidManifest(format!("manifest does not parse: {err}")))?;
    if pinned.is_empty() {
        return Err(UpdateError::NoPinnedKeys);
    }
    let key = pinned
        .iter()
        .find(|key| key.key_id == signed.body.key_id)
        .ok_or_else(|| UpdateError::UnknownSigner(signed.body.key_id.clone()))?;
    let signature_bytes: [u8; 64] = hex_decode(&signed.signature)
        .ok()
        .and_then(|bytes| bytes.try_into().ok())
        .ok_or(UpdateError::BadSignature)?;
    let verifying_key = VerifyingKey::from_bytes(&key.public_key)
        .map_err(|_| UpdateError::BadKey(format!("pinned key {:?} is undecodable", key.key_id)))?;
    let payload = signed.body.signing_payload()?;
    verifying_key
        .verify(&payload, &Signature::from_bytes(&signature_bytes))
        .map_err(|_| UpdateError::BadSignature)?;
    if signed.body.expires_at_unix <= now_unix {
        return Err(UpdateError::Expired);
    }
    // Structural soundness of the fields the checker will act
    // on. Each is inside the signed body, so a failure here
    // means the release signer itself published nonsense.
    signed.body.version()?;
    if signed.body.artefact_len == 0 || signed.body.artefact_len > MAX_ARTEFACT_BYTES {
        return Err(UpdateError::InvalidManifest(format!(
            "artefact_len {} is outside 1..={MAX_ARTEFACT_BYTES}",
            signed.body.artefact_len
        )));
    }
    let digest = hex_decode(&signed.body.artefact_sha256).map_err(|err| {
        UpdateError::InvalidManifest(format!("artefact_sha256 is not hex: {err}"))
    })?;
    if digest.len() != 32 {
        return Err(UpdateError::InvalidManifest(format!(
            "artefact_sha256 is {} bytes, want 32",
            digest.len()
        )));
    }
    let artefact_url = spiral_core::Url::parse(&signed.body.artefact_url).map_err(|err| {
        UpdateError::InvalidManifest(format!("artefact_url does not parse: {err}"))
    })?;
    if !matches!(artefact_url.scheme(), "http" | "https") || artefact_url.host_str().is_none() {
        return Err(UpdateError::InvalidManifest(format!(
            "artefact_url {:?} is not an absolute http(s) URL with a host",
            signed.body.artefact_url
        )));
    }
    let rotation = match &signed.body.rotate_to {
        None => None,
        Some(statement) => {
            let successor = PinnedKey::from_hex(&statement.key_id, &statement.public_key_hex)
                .map_err(|err| UpdateError::InvalidManifest(format!("bad rotation: {err}")))?;
            match pinned.iter().find(|key| key.key_id == successor.key_id) {
                // Same id, same bytes: a harmless restatement.
                Some(existing) if existing.public_key == successor.public_key => None,
                Some(_) => {
                    return Err(UpdateError::RotationConflict(format!(
                        "rotation renames key {:?} to different key bytes",
                        successor.key_id
                    )));
                }
                None => Some(successor),
            }
        }
    };
    Ok(VerifiedManifest {
        body: signed.body,
        rotation,
    })
}

/// Lowercase hex encoding (the form manifests and the state
/// file carry).
pub(crate) fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

/// Hex decoding, either case. Odd lengths and non-hex
/// characters are errors, never truncations.
pub(crate) fn hex_decode(text: &str) -> Result<Vec<u8>, UpdateError> {
    fn nibble(byte: u8) -> Result<u8, UpdateError> {
        match byte {
            b'0'..=b'9' => Ok(byte - b'0'),
            b'a'..=b'f' => Ok(byte - b'a' + 10),
            b'A'..=b'F' => Ok(byte - b'A' + 10),
            _ => Err(UpdateError::InvalidManifest(format!(
                "non-hex character {:?}",
                byte as char
            ))),
        }
    }
    let bytes = text.as_bytes();
    if !bytes.len().is_multiple_of(2) {
        return Err(UpdateError::InvalidManifest("odd-length hex".to_string()));
    }
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.as_chunks::<2>().0 {
        out.push((nibble(pair[0])? << 4) | nibble(pair[1])?);
    }
    Ok(out)
}

/// Sign a manifest body with `key` (the release signer, and the
/// test signer). The browser itself never signs; this exists so
/// the canonical payload has exactly one definition, shared by
/// the tests that prove verification.
#[cfg(test)]
pub(crate) fn sign_body(
    body: &ManifestBody,
    key: &ed25519_dalek::SigningKey,
) -> Result<Vec<u8>, UpdateError> {
    use ed25519_dalek::Signer as _;
    let payload = body.signing_payload()?;
    let signed = SignedManifest {
        body: body.clone(),
        signature: hex_encode(&key.sign(&payload).to_bytes()),
    };
    serde_json::to_vec(&signed)
        .map_err(|err| UpdateError::InvalidManifest(format!("cannot serialise manifest: {err}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::SigningKey;

    /// Deterministic test signer (never a shipped key).
    fn test_signer() -> SigningKey {
        SigningKey::from_bytes(&[7u8; 32])
    }

    fn test_key() -> PinnedKey {
        PinnedKey::from_hex(
            "test-1",
            &hex_encode(&test_signer().verifying_key().to_bytes()),
        )
        .expect("test key pins")
    }

    fn sample_body() -> ManifestBody {
        ManifestBody {
            version: "0.2.0".to_string(),
            artefact_url: "https://updates.example.org/spiral-0.2.0.tar.gz".to_string(),
            artefact_sha256: "ab".repeat(32),
            artefact_len: 1234,
            expires_at_unix: 2_000_000_000,
            key_id: "test-1".to_string(),
            rotate_to: None,
        }
    }

    #[test]
    fn version_parses_compares_and_rejects_junk() {
        assert_eq!(
            UpdateVersion::parse("0.2.10").expect("parse"),
            UpdateVersion {
                major: 0,
                minor: 2,
                patch: 10
            }
        );
        assert!(UpdateVersion::parse("0.10.0").unwrap() > UpdateVersion::parse("0.9.99").unwrap());
        assert!(UpdateVersion::parse("1.0.0").unwrap() > UpdateVersion::parse("0.99.99").unwrap());
        assert_eq!(UpdateVersion::parse("0.2.0").unwrap().to_string(), "0.2.0");
        for junk in [
            "",
            "1",
            "1.2",
            "1.2.3.4",
            "1..2",
            ".1.2",
            "1.2.",
            "a.b.c",
            "1.2.x",
            "-1.2.3",
            "+1.2.3",
            "1.2.3-beta",
            "1.2.3 ",
            " 1.2.3",
            "99999999999999999999.0.0",
        ] {
            assert!(UpdateVersion::parse(junk).is_err(), "{junk:?} must refuse");
        }
    }

    #[test]
    fn hex_round_trips_and_rejects_junk() {
        assert_eq!(hex_encode(&[0x00, 0xab, 0xff]), "00abff");
        assert_eq!(
            hex_decode("00ABff").expect("decode"),
            vec![0x00, 0xab, 0xff]
        );
        assert_eq!(hex_decode("").expect("empty"), Vec::<u8>::new());
        for junk in ["0", "zz", "0g", "00 11"] {
            assert!(hex_decode(junk).is_err(), "{junk:?} must refuse");
        }
    }

    #[test]
    fn production_keys_parse_or_refuse() {
        // Ordinary builds bake no keys; the check must still
        // succeed with an empty set (fail-closed happens at
        // verification time, not construction time).
        let keys = production_pinned_keys().expect("production keys parse");
        for key in &keys {
            assert!(!key.key_id.is_empty());
        }
    }

    #[test]
    fn correctly_signed_manifest_verifies() {
        let manifest = sign_body(&sample_body(), &test_signer()).expect("sign");
        let verified = verify_manifest(&manifest, &[test_key()], 1_700_000_000)
            .expect("valid manifest verifies");
        assert_eq!(
            verified.body.version().expect("version parses"),
            UpdateVersion::parse("0.2.0").unwrap()
        );
        assert_eq!(verified.rotation, None);
    }

    #[test]
    fn tampered_body_fails_signature() {
        let manifest = sign_body(&sample_body(), &test_signer()).expect("sign");
        // Flip the patch digit after signing: the signature no
        // longer covers the body the checker would act on.
        let tampered =
            String::from_utf8(manifest)
                .expect("utf8")
                .replacen("\"0.2.0\"", "\"0.3.0\"", 1);
        match verify_manifest(tampered.as_bytes(), &[test_key()], 1_700_000_000) {
            Err(UpdateError::BadSignature) => {}
            other => panic!("expected BadSignature, got {other:?}"),
        }
    }

    #[test]
    fn unknown_signer_and_empty_pinned_set_refuse() {
        let manifest = sign_body(&sample_body(), &test_signer()).expect("sign");
        match verify_manifest(&manifest, &[], 1_700_000_000) {
            Err(UpdateError::NoPinnedKeys) => {}
            other => panic!("expected NoPinnedKeys, got {other:?}"),
        }
        let other_key = PinnedKey::from_hex(
            "other-1",
            &hex_encode(
                &SigningKey::from_bytes(&[9u8; 32])
                    .verifying_key()
                    .to_bytes(),
            ),
        )
        .expect("other key");
        match verify_manifest(&manifest, &[other_key], 1_700_000_000) {
            Err(UpdateError::UnknownSigner(id)) => assert_eq!(id, "test-1"),
            other => panic!("expected UnknownSigner, got {other:?}"),
        }
    }

    #[test]
    fn expired_manifest_refuses_at_and_after_expiry() {
        let manifest = sign_body(&sample_body(), &test_signer()).expect("sign");
        for now in [2_000_000_000, 2_000_000_001] {
            match verify_manifest(&manifest, &[test_key()], now) {
                Err(UpdateError::Expired) => {}
                other => panic!("expected Expired at {now}, got {other:?}"),
            }
        }
        assert!(verify_manifest(&manifest, &[test_key()], 1_999_999_999).is_ok());
    }

    #[test]
    fn structurally_bad_signed_bodies_refuse() {
        let mut mutations: Vec<ManifestBody> = Vec::new();
        let mut bad_version = sample_body();
        bad_version.version = "0.2".to_string();
        mutations.push(bad_version);
        let mut bad_digest = sample_body();
        bad_digest.artefact_sha256 = "xyz".to_string();
        mutations.push(bad_digest);
        let mut short_digest = sample_body();
        short_digest.artefact_sha256 = "ab".repeat(16);
        mutations.push(short_digest);
        let mut zero_len = sample_body();
        zero_len.artefact_len = 0;
        mutations.push(zero_len);
        let mut ftp_url = sample_body();
        ftp_url.artefact_url = "ftp://updates.example.org/a.tar.gz".to_string();
        mutations.push(ftp_url);
        let mut relative_url = sample_body();
        relative_url.artefact_url = "/artefact.tar.gz".to_string();
        mutations.push(relative_url);
        for body in mutations {
            let manifest = sign_body(&body, &test_signer()).expect("sign");
            match verify_manifest(&manifest, &[test_key()], 1_700_000_000) {
                Err(UpdateError::InvalidManifest(_)) => {}
                other => panic!("expected InvalidManifest for {body:?}, got {other:?}"),
            }
        }
    }

    #[test]
    fn rotation_is_returned_and_conflicts_refuse() {
        let successor = SigningKey::from_bytes(&[11u8; 32]);
        let mut body = sample_body();
        body.rotate_to = Some(Rotation {
            key_id: "test-2".to_string(),
            public_key_hex: hex_encode(&successor.verifying_key().to_bytes()),
        });
        let manifest = sign_body(&body, &test_signer()).expect("sign");
        let verified = verify_manifest(&manifest, &[test_key()], 1_700_000_000)
            .expect("rotation manifest verifies");
        let rotation = verified.rotation.expect("rotation returned");
        assert_eq!(rotation.key_id, "test-2");
        assert_eq!(rotation.public_key, successor.verifying_key().to_bytes());

        // Renaming a pinned id to different bytes conflicts.
        let mut conflict = sample_body();
        conflict.rotate_to = Some(Rotation {
            key_id: "test-1".to_string(),
            public_key_hex: hex_encode(&successor.verifying_key().to_bytes()),
        });
        let manifest = sign_body(&conflict, &test_signer()).expect("sign");
        match verify_manifest(&manifest, &[test_key()], 1_700_000_000) {
            Err(UpdateError::RotationConflict(_)) => {}
            other => panic!("expected RotationConflict, got {other:?}"),
        }

        // Restating the pinned key itself is a no-op.
        let mut restated = sample_body();
        restated.rotate_to = Some(Rotation {
            key_id: "test-1".to_string(),
            public_key_hex: hex_encode(&test_signer().verifying_key().to_bytes()),
        });
        let manifest = sign_body(&restated, &test_signer()).expect("sign");
        let verified = verify_manifest(&manifest, &[test_key()], 1_700_000_000)
            .expect("restated rotation verifies");
        assert_eq!(verified.rotation, None);
    }

    #[test]
    fn unknown_manifest_fields_refuse() {
        let manifest = sign_body(&sample_body(), &test_signer()).expect("sign");
        let mut value: serde_json::Value =
            serde_json::from_slice(&manifest).expect("manifest json");
        value["body"]["surprise"] = serde_json::json!(true);
        let bytes = serde_json::to_vec(&value).expect("serialise");
        match verify_manifest(&bytes, &[test_key()], 1_700_000_000) {
            Err(UpdateError::InvalidManifest(_)) => {}
            other => panic!("expected InvalidManifest, got {other:?}"),
        }
    }
}
