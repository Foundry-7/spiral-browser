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
//! manifests all refuse and stage nothing.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use ed25519_dalek::{Signer as _, SigningKey};
use serde::Serialize;
use spiral_browser::{
    configure_update_source, update_settings_view, CheckOutcome, PinnedKey, UpdateChecker,
    UpdateError, UpdateVersion,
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
