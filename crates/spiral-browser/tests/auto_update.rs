//! Integration test: auto-update end to end (M3-31, ADR 0051).
//!
//! Drives the public update API exactly as the binary modes do:
//! configure a user-chosen source, then check with a checker
//! whose client is the confined production posture (injected
//! here with a loopback allowance so the hermetic server can
//! answer). The manifest is signed with a deterministic test
//! key through a mirror of the ADR 0051 payload definition —
//! if the production canonical encoding and this mirror ever
//! diverge, verification fails here. A verified newer manifest
//! stages its bundle without executing anything; tampered,
//! expired, wrongly-signed, downgrade and unknown-signer
//! manifests all refuse and stage nothing. The `binary_*`
//! tests drive the `spiral-browser` binary itself through its
//! update modes and its startup preflight, the path a user
//! drives; when the test binary was built with the
//! `test-a` key pinned (`SPIRAL_UPDATE_PINNED_KEYS`), the
//! preflight test proves a signed apply and rollback through
//! the binary, and otherwise proves the same binary fails
//! closed with no pinned keys.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};

use ed25519_dalek::{Signer as _, SigningKey};
use serde::Serialize;
use spiral_browser::{
    configure_update_source, production_pinned_keys, update_settings_view, CheckOutcome, PinnedKey,
    UpdateChecker, UpdateError, UpdateVersion,
};
use spiral_crypto::Crypto;
use spiral_net::{DnsResolver, EgressPolicy};
use spiral_network::Client;

const NOW: u64 = 1_700_000_000;

/// Mirror of the manifest body in ADR 0051 payload order. The
/// production verifier reserialises its own struct in the same
/// order; signing this mirror's encoding proves they agree.
#[derive(Clone, Serialize)]
struct TestRotation {
    key_id: String,
    public_key_hex: String,
}

#[derive(Clone, Serialize)]
struct TestBody {
    version: String,
    artefact_url: String,
    artefact_sha256: String,
    artefact_len: u64,
    expires_at_unix: u64,
    key_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    rotate_to: Option<TestRotation>,
}

#[derive(Serialize)]
struct TestSigned {
    body: TestBody,
    signature: String,
}

fn hex_encode(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn sign(body: &TestBody, key: &SigningKey) -> Vec<u8> {
    let payload = serde_json::to_vec(body).expect("body serialises");
    let signed = TestSigned {
        body: body.clone(),
        signature: hex_encode(&key.sign(&payload).to_bytes()),
    };
    serde_json::to_vec(&signed).expect("manifest serialises")
}

/// Deterministic test signers (never shipped keys).
fn signer_a() -> SigningKey {
    SigningKey::from_bytes(&[42u8; 32])
}
fn signer_b() -> SigningKey {
    SigningKey::from_bytes(&[43u8; 32])
}
fn pinned(signer: &SigningKey, key_id: &str) -> PinnedKey {
    PinnedKey::from_hex(key_id, &hex_encode(&signer.verifying_key().to_bytes()))
        .expect("test key pins")
}

/// A hand-built ustar archive (see the staging unit tests for
/// the same fixture reason): one bundle with a marker binary.
fn bundle_tar_gz(marker: &[u8]) -> Vec<u8> {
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

/// Loopback server answering `/manifest.json` and
/// `/artefact.tar.gz` from mutable slots, so a test can swap
/// the manifest between checks (rotation).
struct UpdateServer {
    port: u16,
    manifest: Arc<Mutex<Vec<u8>>>,
    artefact: Arc<Mutex<Vec<u8>>>,
}

impl UpdateServer {
    fn start(manifest: Vec<u8>, artefact: Vec<u8>) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind update server");
        let port = listener.local_addr().expect("addr").port();
        let manifest_slot = Arc::new(Mutex::new(manifest));
        let artefact_slot = Arc::new(Mutex::new(artefact));
        let manifest_thread = Arc::clone(&manifest_slot);
        let artefact_thread = Arc::clone(&artefact_slot);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                let manifest_thread = Arc::clone(&manifest_thread);
                let artefact_thread = Arc::clone(&artefact_thread);
                std::thread::spawn(move || {
                    let mut buf = [0u8; 4096];
                    let mut received: Vec<u8> = Vec::new();
                    while !received.windows(4).any(|w| w == b"\r\n\r\n") {
                        match stream.read(&mut buf) {
                            Ok(0) | Err(_) => return,
                            Ok(n) => received.extend_from_slice(&buf[..n]),
                        }
                    }
                    let request = String::from_utf8_lossy(&received);
                    let path = request
                        .split_whitespace()
                        .nth(1)
                        .unwrap_or("/")
                        .split('?')
                        .next()
                        .unwrap_or("/");
                    let body = match path {
                        "/manifest.json" => manifest_thread.lock().expect("manifest lock").clone(),
                        "/artefact.tar.gz" => {
                            artefact_thread.lock().expect("artefact lock").clone()
                        }
                        _ => Vec::new(),
                    };
                    let status = if body.is_empty() { 404 } else { 200 };
                    let mut response = format!(
                        "HTTP/1.1 {status} X\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                        body.len()
                    )
                    .into_bytes();
                    response.extend_from_slice(&body);
                    let _ = stream.write_all(&response);
                    let _ = stream.flush();
                });
            }
        });
        Self {
            port,
            manifest: manifest_slot,
            artefact: artefact_slot,
        }
    }

    fn manifest_url(&self) -> String {
        format!("http://127.0.0.1:{}/manifest.json", self.port)
    }

    fn artefact_url(&self) -> String {
        format!("http://127.0.0.1:{}/artefact.tar.gz", self.port)
    }

    fn set_manifest(&self, manifest: Vec<u8>) {
        *self.manifest.lock().expect("manifest lock") = manifest;
    }
}

fn loopback_client(port: u16) -> Client<DnsResolver> {
    let mut resolver = DnsResolver::new();
    let _ = resolver.init();
    let mut client = Client::new(resolver);
    client.set_egress_policy(Some(
        EgressPolicy::confined()
            .with_allowed_hosts(["127.0.0.1"])
            .with_allowed_ports([port])
            .with_loopback_allowed(true),
    ));
    client
}

/// The production posture: confined, no loopback allowance.
fn confined_client() -> Client<DnsResolver> {
    let mut resolver = DnsResolver::new();
    let _ = resolver.init();
    let mut client = Client::new(resolver);
    client.confine_egress();
    client
}

fn temp_state_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "spiral-auto-update-test-{}-{tag}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("state dir");
    dir
}

fn installed() -> UpdateVersion {
    UpdateVersion::parse("0.1.0").expect("installed version")
}

fn body_for(
    server: &UpdateServer,
    version: &str,
    artefact: &[u8],
    key_id: &str,
    expires_at_unix: u64,
) -> TestBody {
    TestBody {
        version: version.to_string(),
        artefact_url: server.artefact_url(),
        artefact_sha256: Crypto::new().sha256_hex(artefact),
        artefact_len: artefact.len() as u64,
        expires_at_unix,
        key_id: key_id.to_string(),
        rotate_to: None,
    }
}

fn checker(server: &UpdateServer, dir: &PathBuf, pinned_keys: Vec<PinnedKey>) -> UpdateChecker {
    UpdateChecker::with_client(loopback_client(server.port), dir, installed(), pinned_keys)
}

#[tokio::test]
async fn signed_newer_manifest_stages_verified_bundle() {
    let artefact = bundle_tar_gz(b"new binary");
    let server = UpdateServer::start(Vec::new(), artefact.clone());
    let manifest = sign(
        &body_for(&server, "0.2.0", &artefact, "test-a", NOW + 3600),
        &signer_a(),
    );
    server.set_manifest(manifest);
    let dir = temp_state_dir("stages");
    configure_update_source(&dir, &server.manifest_url()).expect("configure");
    let mut update = checker(&server, &dir, vec![pinned(&signer_a(), "test-a")]);

    let outcome = update.check_and_stage(NOW).await.expect("check stages");
    let CheckOutcome::Staged {
        version,
        bundle_path,
    } = outcome
    else {
        panic!("expected Staged, got {outcome:?}");
    };
    assert_eq!(version, UpdateVersion::parse("0.2.0").unwrap());
    assert_eq!(
        std::fs::read(bundle_path.join("Contents/MacOS/spiral-browser")).expect("staged marker"),
        b"new binary"
    );
    let view = update_settings_view(&dir, &installed());
    assert_eq!(
        view.source_url.as_deref(),
        Some(server.manifest_url().as_str())
    );
    assert_eq!(view.staged_version.as_deref(), Some("0.2.0"));
    assert!(view
        .last_outcome
        .expect("outcome")
        .contains("staged update 0.2.0"));

    // A second check of the same manifest stages nothing new.
    let outcome = update.check_and_stage(NOW).await.expect("recheck");
    assert!(
        matches!(outcome, CheckOutcome::AlreadyStaged { .. }),
        "{outcome:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn tampered_artefact_digest_refuses_and_stages_nothing() {
    let served = bundle_tar_gz(b"actual binary");
    let server = UpdateServer::start(Vec::new(), served.clone());
    // The manifest digests different bytes than the source sends.
    let mut body = body_for(&server, "0.2.0", b"expected binary", "test-a", NOW + 3600);
    body.artefact_len = served.len() as u64;
    server.set_manifest(sign(&body, &signer_a()));
    let dir = temp_state_dir("digest");
    configure_update_source(&dir, &server.manifest_url()).expect("configure");
    let mut update = checker(&server, &dir, vec![pinned(&signer_a(), "test-a")]);
    match update.check_and_stage(NOW).await {
        Err(UpdateError::DigestMismatch { .. }) => {}
        other => panic!("expected DigestMismatch, got {other:?}"),
    }
    let view = update_settings_view(&dir, &installed());
    assert_eq!(view.staged_version, None);
    assert!(!dir.join("staging").exists(), "nothing staged on refusal");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn bad_signature_expired_and_unknown_signer_refuse() {
    let artefact = bundle_tar_gz(b"new binary");
    let server = UpdateServer::start(Vec::new(), artefact.clone());
    let dir = temp_state_dir("refusals");
    configure_update_source(&dir, &server.manifest_url()).expect("configure");

    // Bad signature: flip one hex digit of the signature.
    let mut manifest = sign(
        &body_for(&server, "0.2.0", &artefact, "test-a", NOW + 3600),
        &signer_a(),
    );
    let text = String::from_utf8(manifest.clone()).expect("utf8");
    let flipped = text.replacen("\"signature\":\"", "\"signature\":\"0", 1);
    assert_ne!(flipped, text);
    manifest = flipped.into_bytes();
    server.set_manifest(manifest);
    let mut update = checker(&server, &dir, vec![pinned(&signer_a(), "test-a")]);
    match update.check_and_stage(NOW).await {
        Err(UpdateError::BadSignature) => {}
        other => panic!("expected BadSignature, got {other:?}"),
    }

    // Expired at exactly `now`.
    server.set_manifest(sign(
        &body_for(&server, "0.2.0", &artefact, "test-a", NOW),
        &signer_a(),
    ));
    let mut update = checker(&server, &dir, vec![pinned(&signer_a(), "test-a")]);
    match update.check_and_stage(NOW).await {
        Err(UpdateError::Expired) => {}
        other => panic!("expected Expired, got {other:?}"),
    }

    // Signed by B, pinned set holds only A.
    server.set_manifest(sign(
        &body_for(&server, "0.2.0", &artefact, "test-b", NOW + 3600),
        &signer_b(),
    ));
    let mut update = checker(&server, &dir, vec![pinned(&signer_a(), "test-a")]);
    match update.check_and_stage(NOW).await {
        Err(UpdateError::UnknownSigner(id)) => assert_eq!(id, "test-b"),
        other => panic!("expected UnknownSigner, got {other:?}"),
    }
    let view = update_settings_view(&dir, &installed());
    assert_eq!(view.staged_version, None);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn equal_version_is_up_to_date_and_older_refuses() {
    let artefact = bundle_tar_gz(b"same binary");
    let server = UpdateServer::start(Vec::new(), artefact.clone());
    let dir = temp_state_dir("versions");
    configure_update_source(&dir, &server.manifest_url()).expect("configure");

    server.set_manifest(sign(
        &body_for(&server, "0.1.0", &artefact, "test-a", NOW + 3600),
        &signer_a(),
    ));
    let mut update = checker(&server, &dir, vec![pinned(&signer_a(), "test-a")]);
    let outcome = update
        .check_and_stage(NOW)
        .await
        .expect("equal version checks");
    assert_eq!(
        outcome,
        CheckOutcome::UpToDate {
            version: UpdateVersion::parse("0.1.0").unwrap()
        }
    );

    server.set_manifest(sign(
        &body_for(&server, "0.0.9", &artefact, "test-a", NOW + 3600),
        &signer_a(),
    ));
    let mut update = checker(&server, &dir, vec![pinned(&signer_a(), "test-a")]);
    match update.check_and_stage(NOW).await {
        Err(UpdateError::NotNewer { .. }) => {}
        other => panic!("expected NotNewer, got {other:?}"),
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn signed_rotation_lets_the_successor_sign_the_next_manifest() {
    let artefact_v3 = bundle_tar_gz(b"v3 binary");
    let artefact_v2 = bundle_tar_gz(b"v2 binary");
    let server = UpdateServer::start(Vec::new(), artefact_v2.clone());
    let dir = temp_state_dir("rotation");
    configure_update_source(&dir, &server.manifest_url()).expect("configure");

    // v0.2.0 signed by A, rotating trust to B.
    let mut body = body_for(&server, "0.2.0", &artefact_v2, "test-a", NOW + 3600);
    body.rotate_to = Some(TestRotation {
        key_id: "test-b".to_string(),
        public_key_hex: hex_encode(&signer_b().verifying_key().to_bytes()),
    });
    server.set_manifest(sign(&body, &signer_a()));
    let mut update = checker(&server, &dir, vec![pinned(&signer_a(), "test-a")]);
    let outcome = update.check_and_stage(NOW).await.expect("rotation stages");
    assert!(
        matches!(outcome, CheckOutcome::Staged { .. }),
        "{outcome:?}"
    );

    // v0.3.0 signed by B only. A fresh checker still pins only A
    // at construction; the persisted rotation must carry it.
    *server.artefact.lock().expect("artefact lock") = artefact_v3.clone();
    server.set_manifest(sign(
        &body_for(&server, "0.3.0", &artefact_v3, "test-b", NOW + 3600),
        &signer_b(),
    ));
    let mut update = checker(&server, &dir, vec![pinned(&signer_a(), "test-a")]);
    let outcome = update.check_and_stage(NOW).await.expect("successor stages");
    let CheckOutcome::Staged { bundle_path, .. } = outcome else {
        panic!("expected Staged, got {outcome:?}");
    };
    assert_eq!(
        std::fs::read(bundle_path.join("Contents/MacOS/spiral-browser")).expect("v3 marker"),
        b"v3 binary"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn confined_client_refuses_a_loopback_source() {
    // The production posture (confine_egress, as installed by
    // UpdateChecker::new) must refuse even a correctly signed
    // loopback source: the test server is exactly the kind of
    // destination update fetches never dial in production.
    let artefact = bundle_tar_gz(b"new binary");
    let server = UpdateServer::start(Vec::new(), artefact.clone());
    server.set_manifest(sign(
        &body_for(&server, "0.2.0", &artefact, "test-a", NOW + 3600),
        &signer_a(),
    ));
    let dir = temp_state_dir("confined");
    configure_update_source(&dir, &server.manifest_url()).expect("configure");
    let mut update = UpdateChecker::with_client(
        confined_client(),
        &dir,
        installed(),
        vec![pinned(&signer_a(), "test-a")],
    );
    match update.check_and_stage(NOW).await {
        Err(UpdateError::Network(_)) => {}
        other => panic!("expected confined Network refusal, got {other:?}"),
    }
    let view = update_settings_view(&dir, &installed());
    assert_eq!(view.staged_version, None);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn unconfigured_checker_refuses_without_any_fetch() {
    let artefact = bundle_tar_gz(b"new binary");
    let server = UpdateServer::start(Vec::new(), artefact);
    let dir = temp_state_dir("unconfigured");
    let view = update_settings_view(&dir, &installed());
    assert_eq!(view.source_url, None, "updates off until configured");
    let mut update = checker(&server, &dir, vec![pinned(&signer_a(), "test-a")]);
    match update.check_and_stage(NOW).await {
        Err(UpdateError::NotConfigured) => {}
        other => panic!("expected NotConfigured, got {other:?}"),
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn forged_persisted_rotation_is_refused() {
    // Regression: a `rotated_keys` entry written straight into
    // `update-state.json` by whoever can write the profile must
    // never mint trust in a new signer. The forged entry here
    // even carries self-signed "evidence" from the attacker's
    // own key; it does not chain from the pinned `test-a`, so
    // the checker refuses before fetching anything the
    // attacker signed.
    let artefact = bundle_tar_gz(b"evil binary");
    let server = UpdateServer::start(Vec::new(), artefact.clone());
    let dir = temp_state_dir("forged-rotation");
    configure_update_source(&dir, &server.manifest_url()).expect("configure");

    let mut evidence_body = body_for(&server, "0.2.0", &artefact, "test-b", NOW + 3600);
    evidence_body.rotate_to = Some(TestRotation {
        key_id: "test-b".to_string(),
        public_key_hex: hex_encode(&signer_b().verifying_key().to_bytes()),
    });
    let evidence = String::from_utf8(sign(&evidence_body, &signer_b())).expect("evidence utf8");
    let state_path = dir.join("update-state.json");
    let mut state: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&state_path).expect("state")).expect("state json");
    state["rotated_keys"] = serde_json::json!([{
        "key_id": "test-b",
        "public_key_hex": hex_encode(&signer_b().verifying_key().to_bytes()),
        "evidence": evidence,
    }]);
    std::fs::write(
        &state_path,
        serde_json::to_vec(&state).expect("state serialises"),
    )
    .expect("forge state");

    server.set_manifest(sign(
        &body_for(&server, "0.2.0", &artefact, "test-b", NOW + 3600),
        &signer_b(),
    ));
    let mut update = checker(&server, &dir, vec![pinned(&signer_a(), "test-a")]);
    match update.check_and_stage(NOW).await {
        Err(UpdateError::StateCorrupt(_)) => {}
        other => panic!("expected StateCorrupt refusal for forged rotation, got {other:?}"),
    }
    let view = update_settings_view(&dir, &installed());
    assert_eq!(view.staged_version, None, "forged rotation staged nothing");
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[tokio::test]
async fn primary_refusal_is_returned_when_recording_it_fails() {
    // Regression: with the state directory read-only, recording
    // the check outcome fails — the caller must still see the
    // primary refusal (BadSignature), not the secondary I/O
    // error from the failed save.
    use std::os::unix::fs::PermissionsExt as _;
    let artefact = bundle_tar_gz(b"new binary");
    let server = UpdateServer::start(Vec::new(), artefact.clone());
    let mut manifest = sign(
        &body_for(&server, "0.2.0", &artefact, "test-a", NOW + 3600),
        &signer_a(),
    );
    let text = String::from_utf8(manifest.clone()).expect("utf8");
    manifest = text
        .replacen("\"signature\":\"", "\"signature\":\"0", 1)
        .into_bytes();
    server.set_manifest(manifest);
    let dir = temp_state_dir("primary-error");
    configure_update_source(&dir, &server.manifest_url()).expect("configure");
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o500))
        .expect("make state dir read-only");
    let mut update = checker(&server, &dir, vec![pinned(&signer_a(), "test-a")]);
    let result = update.check_and_stage(NOW).await;
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))
        .expect("restore state dir permissions");
    match result {
        Err(UpdateError::BadSignature) => {}
        other => panic!("expected primary BadSignature, got {other:?}"),
    }
    let _ = std::fs::remove_dir_all(&dir);
}

fn binary_path() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_spiral-browser"))
}

fn run_binary(binary: &Path, args: &[&str]) -> std::process::Output {
    Command::new(binary)
        .args(args)
        .output()
        .expect("spawn spiral-browser binary")
}

fn output_text(output: &std::process::Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

/// Whether this test build pinned the `test-a` signer at
/// compile time (the binary accept command sets
/// `SPIRAL_UPDATE_PINNED_KEYS` for it).
fn binary_has_test_key() -> bool {
    let expected = signer_a().verifying_key().to_bytes();
    production_pinned_keys()
        .expect("production keys parse")
        .iter()
        .any(|key| key.key_id == "test-a" && key.public_key == expected)
}

/// Whether the accept command asked for the `test-a` key to
/// be pinned at compile time. The test process inherits the
/// invoking environment, so this must agree with
/// [`binary_has_test_key`] or the build is stale.
fn binary_expects_test_key() -> bool {
    std::env::var("SPIRAL_UPDATE_PINNED_KEYS")
        .map(|value| {
            value
                .split(',')
                .any(|entry| entry.trim().starts_with("test-a="))
        })
        .unwrap_or(false)
}

fn fake_bundle_at(path: &Path, marker: &[u8]) {
    std::fs::create_dir_all(path.join("Contents/MacOS")).expect("bundle dirs");
    std::fs::write(path.join("Contents/MacOS/spiral-browser"), marker).expect("marker");
}

#[test]
fn binary_update_modes_configure_status_and_refuse() {
    // The user-driven path: configure a source through the
    // binary, see it in `--update-status`, then `--update-check`
    // against a loopback source. The production binary confines
    // egress, so the check refuses (and records the refusal)
    // rather than staging anything from loopback.
    let artefact = bundle_tar_gz(b"new binary");
    let server = UpdateServer::start(Vec::new(), artefact.clone());
    server.set_manifest(sign(
        &body_for(&server, "0.2.0", &artefact, "test-a", NOW + 3600),
        &signer_a(),
    ));
    let dir = temp_state_dir("binary-modes");
    let update_dir = dir.to_string_lossy().into_owned();

    let configured = run_binary(
        &binary_path(),
        &[
            "--update-configure",
            &server.manifest_url(),
            "--update-dir",
            &update_dir,
        ],
    );
    assert!(configured.status.success(), "{}", output_text(&configured));
    assert!(output_text(&configured).contains("update source configured"));

    let status = run_binary(
        &binary_path(),
        &["--update-status", "--update-dir", &update_dir],
    );
    assert!(status.status.success(), "{}", output_text(&status));
    assert!(output_text(&status).contains(&server.manifest_url()));

    let check = run_binary(
        &binary_path(),
        &["--update-check", "--update-dir", &update_dir],
    );
    assert!(
        !check.status.success(),
        "loopback check must refuse: {}",
        output_text(&check)
    );
    let view = update_settings_view(&dir, &installed());
    assert_eq!(
        view.source_url.as_deref(),
        Some(server.manifest_url().as_str())
    );
    assert_eq!(view.staged_version, None, "refused check staged nothing");
    assert!(
        view.last_outcome.expect("outcome").contains("refused"),
        "refusal recorded for the settings view"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// Seed a legitimate staged `0.2.0` under `dir` (signed by
/// `test-a`) plus a fake install bundle holding a copy of the
/// real binary; return the copied binary's path inside the
/// bundle.
fn seed_binary_preflight(dir: &Path) -> PathBuf {
    let install = dir.join("install").join("Spiral.app");
    fake_bundle_at(&install, b"old binary");
    let exe = install.join("Contents/MacOS/spiral-browser");
    std::fs::copy(binary_path(), &exe).expect("copy binary into fake bundle");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755))
            .expect("make copied binary executable");
    }
    let version = UpdateVersion::parse("0.2.0").expect("version");
    let staging_root = dir.join("staging").join(format!("staged-{version}"));
    fake_bundle_at(&staging_root.join("Spiral.app"), b"new binary");
    let artefact = bundle_tar_gz(b"new binary");
    let artefact_path = dir
        .join("staging")
        .join(format!("staged-{version}.artefact.tar.gz"));
    std::fs::write(&artefact_path, &artefact).expect("artefact");
    let body = TestBody {
        version: "0.2.0".to_string(),
        artefact_url: "https://updates.example.org/artefact.tar.gz".to_string(),
        artefact_sha256: Crypto::new().sha256_hex(&artefact),
        artefact_len: artefact.len() as u64,
        expires_at_unix: 4_000_000_000,
        key_id: "test-a".to_string(),
        rotate_to: None,
    };
    let manifest = sign(&body, &signer_a());
    let state = serde_json::json!({
        "source_url": "https://updates.example.org/manifest.json",
        "rotated_keys": [],
        "last_outcome": null,
        "staged": {
            "version": "0.2.0",
            "bundle_path": staging_root.join("Spiral.app").to_string_lossy(),
            "artefact_path": artefact_path.to_string_lossy(),
            "artefact_sha256": body.artefact_sha256,
            "manifest": String::from_utf8(manifest).expect("manifest utf8"),
        },
        "pending": null,
    });
    std::fs::write(
        dir.join("update-state.json"),
        serde_json::to_vec_pretty(&state).expect("state serialises"),
    )
    .expect("seed state");
    exe
}

#[test]
fn binary_preflight_applies_and_rolls_back_through_the_binary() {
    // Drive the startup preflight through the binary running
    // from a bundle. Built with `test-a` pinned (the accept
    // command), the first run applies the staged build and the
    // second rolls it back because the bundled binary still
    // reports the installed version, not the applied one.
    // Built without pinned keys (ordinary `just check`), the
    // same binary must fail closed and touch nothing.
    let dir = temp_state_dir("binary-preflight");
    let exe = seed_binary_preflight(&dir);
    let install = dir.join("install").join("Spiral.app");
    let original_binary = std::fs::read(&exe).expect("copied binary");
    let update_dir = dir.to_string_lossy().into_owned();

    let first = run_binary(&exe, &["--update-preflight", "--update-dir", &update_dir]);
    assert_eq!(
        binary_has_test_key(),
        binary_expects_test_key(),
        "compile-time pinned keys disagree with the invoking environment; the build is stale — rebuild under the same SPIRAL_UPDATE_PINNED_KEYS"
    );
    if binary_has_test_key() {
        assert!(first.status.success(), "{}", output_text(&first));
        assert!(
            output_text(&first).contains("applied"),
            "{}",
            output_text(&first)
        );
        let marker = install.join("Contents/MacOS/spiral-browser");
        assert_eq!(
            std::fs::read(&marker).expect("applied marker"),
            b"new binary"
        );

        // The applied build in production would be the real new
        // binary; restore the running binary so the next launch
        // executes, then preflight decides keep-or-roll-back.
        std::fs::copy(binary_path(), &marker).expect("restore applied binary");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&marker, std::fs::Permissions::from_mode(0o755))
                .expect("executable");
        }
        let second = run_binary(
            &marker,
            &["--update-preflight", "--update-dir", &update_dir],
        );
        assert!(!second.status.success(), "{}", output_text(&second));
        assert_eq!(
            std::fs::read(install.join("Contents/MacOS/spiral-browser")).expect("rolled back"),
            original_binary,
            "previous build restored by rollback"
        );
    } else {
        assert!(!first.status.success(), "{}", output_text(&first));
        assert_eq!(
            std::fs::read(&exe).expect("untouched binary"),
            original_binary,
            "fail-closed preflight touched nothing"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn binary_preflight_refuses_a_forged_staged_path() {
    // The binary counterpart of the library forged-state test:
    // a staged bundle_path outside the derived staging area
    // refuses through `--update-preflight`, in every build.
    let dir = temp_state_dir("binary-forged");
    let exe = seed_binary_preflight(&dir);
    let original_binary = std::fs::read(&exe).expect("copied binary");
    let attacker = dir.join("attacker").join("Spiral.app");
    fake_bundle_at(&attacker, b"evil binary");
    let state_path = dir.join("update-state.json");
    let mut state: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&state_path).expect("state")).expect("state json");
    state["staged"]["bundle_path"] =
        serde_json::Value::String(attacker.to_string_lossy().into_owned());
    std::fs::write(
        &state_path,
        serde_json::to_vec(&state).expect("state serialises"),
    )
    .expect("forge state");
    let update_dir = dir.to_string_lossy().into_owned();

    let run = run_binary(&exe, &["--update-preflight", "--update-dir", &update_dir]);
    assert!(
        !run.status.success(),
        "forged preflight must refuse: {}",
        output_text(&run)
    );
    assert_eq!(
        std::fs::read(&exe).expect("untouched binary"),
        original_binary,
        "running bundle untouched"
    );
    assert_eq!(
        std::fs::read(attacker.join("Contents/MacOS/spiral-browser")).expect("attacker marker"),
        b"evil binary",
        "attacker bundle untouched"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
