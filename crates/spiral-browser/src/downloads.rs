//! Downloads (M3-02).
//!
//! A download fetches through the streaming client into a
//! `<dest>.part` file and renames it into place only on a
//! complete 2xx body, so a failed transfer never leaves a
//! plausible-looking partial file at the destination. The
//! default client is egress-confined (the M2-10 policy:
//! loopback/private/link-local destinations refused per hop,
//! redirects included) — user downloads inherit the same
//! confinement as agent fetches; a loopback URL in tests
//! injects an explicitly loopback-allowing client instead.
//!
//! Agent-driven downloads are ledgered (ADR 0030/M3-02):
//! [`DownloadManager::download_agent_driven`] appends one
//! `download` entry to the runtime's egress ledger per
//! attempt, after the outcome is known — `complete` only
//! when the file landed, mirroring the gate's
//! ledger-after-effect rule. The ledger payload is the
//! destination path (only its digest is stored); the byte
//! count lives on the returned [`DownloadRecord`].

use std::io::Write;
use std::path::{Path, PathBuf};

use spiral_agent::EgressLedger;
use spiral_net::DnsResolver;
use spiral_network::Client;
use thiserror::Error;

use crate::agent::AgentRuntime;

/// Download failures. Every failure is also recorded on the
/// manager as a [`DownloadState::Failed`] record before
/// returning, so the shell's download list is complete even
/// for refused transfers.
#[derive(Debug, Error)]
pub enum DownloadError {
    #[error("network: {0}")]
    Network(String),
    #[error("download returned HTTP {0} for {1}")]
    BadStatus(u16, String),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("ledger: {0}")]
    Ledger(String),
}

pub type DownloadResult<T> = std::result::Result<T, DownloadError>;

/// Outcome of one download attempt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DownloadState {
    /// File landed at the destination with `bytes` bytes.
    Complete,
    /// Transfer failed; payload is the error's Display text.
    Failed(String),
}

/// One download attempt's record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DownloadRecord {
    /// Source URL.
    pub url: String,
    /// Destination file path.
    pub dest: PathBuf,
    /// Bytes written (`0` unless complete).
    pub bytes: u64,
    /// Outcome.
    pub state: DownloadState,
}

/// Filename suggestion derived from a URL's last path segment,
/// query/fragment stripped. Falls back to `download` when the
/// URL has no usable segment (bare authority, trailing slash,
/// or a segment that is only dots).
///
/// The result is a single path component on every platform:
/// the shell joins it onto the downloads directory, and a
/// page URL must never steer that outside the directory
/// (Windows separator/drive traversal collapses here; see
/// the inline notes in the body). Filename reduction, not a
/// sandbox — `spiral-sandbox`'s path policy stays the place
/// for a policy-checked join when one is wired in.
#[must_use]
pub fn suggested_filename(url: &str) -> String {
    let path = url.split(['?', '#']).next().unwrap_or(url);
    // Split on '\\' too: Windows treats it as a separator, so a
    // traversal segment must collapse to its final component
    // here rather than survive into a `Path::join`.
    let last = path.rsplit(['/', '\\']).next().unwrap_or("");
    let last = last.trim();
    // Drop a leading drive prefix (`C:`).
    let without_drive = if last.len() >= 2
        && last.as_bytes()[0].is_ascii_alphabetic()
        && last.as_bytes()[1] == b':'
    {
        &last[2..]
    } else {
        last
    };
    let sanitised: String = without_drive
        .chars()
        .map(|ch| match ch {
            '/' | '\\' | ':' => '_',
            _ => ch,
        })
        .collect();
    let sanitised = sanitised.trim_matches(|ch| ch == '.' || ch == ' ');
    if sanitised.is_empty() || sanitised.chars().all(|c| c == '.') {
        "download".to_string()
    } else {
        sanitised.to_string()
    }
}

/// Download state for the shell: records plus the confined
/// fetch client.
pub struct DownloadManager {
    client: Client<DnsResolver>,
    records: Vec<DownloadRecord>,
}

impl DownloadManager {
    /// A manager whose client is egress-confined (loopback
    /// and private destinations refused).
    pub fn new() -> Result<Self, DownloadError> {
        let mut resolver = DnsResolver::new();
        resolver
            .init()
            .map_err(|err| DownloadError::Network(err.to_string()))?;
        let mut client = Client::new(resolver);
        client.confine_egress();
        Ok(Self {
            client,
            records: Vec::new(),
        })
    }

    /// A manager over an explicit client (tests inject a
    /// loopback-allowed policy).
    #[must_use]
    pub fn with_client(client: Client<DnsResolver>) -> Self {
        Self {
            client,
            records: Vec::new(),
        }
    }

    /// Every attempt, in order.
    #[must_use]
    pub fn records(&self) -> &[DownloadRecord] {
        &self.records
    }

    /// Download `url` to `dest` (user-initiated; confined per
    /// the client's policy). Parent directories are created.
    pub async fn download(
        &mut self,
        url: &str,
        dest: impl AsRef<Path>,
    ) -> DownloadResult<DownloadRecord> {
        let dest = dest.as_ref().to_path_buf();
        match self.fetch_to(url, &dest).await {
            Ok(bytes) => {
                let record = DownloadRecord {
                    url: url.to_string(),
                    dest,
                    bytes,
                    state: DownloadState::Complete,
                };
                self.records.push(record.clone());
                Ok(record)
            }
            Err(err) => {
                let record = DownloadRecord {
                    url: url.to_string(),
                    dest,
                    bytes: 0,
                    state: DownloadState::Failed(err.to_string()),
                };
                self.records.push(record);
                Err(err)
            }
        }
    }

    /// Agent-driven download: same transfer, plus one egress
    /// ledger entry once the outcome is known. A ledger
    /// failure after a landed file is surfaced as an error
    /// (the record still shows Complete — the file did land;
    /// the audit gap is the caller's to resolve, loudly).
    pub async fn download_agent_driven(
        &mut self,
        url: &str,
        dest: impl AsRef<Path>,
        runtime: &AgentRuntime,
        now: u64,
    ) -> DownloadResult<DownloadRecord> {
        let dest = dest.as_ref().to_path_buf();
        let outcome = self.download(url, &dest).await;
        let ledger: &EgressLedger = runtime.ledger();
        // `complete` mirrors the gate's outcome vocabulary;
        // failures carry the error text so the audit shows
        // the attempt and why it did not land.
        let (payload, outcome_text): (Vec<u8>, String) = match &outcome {
            Ok(_) => (
                dest.to_string_lossy().into_owned().into_bytes(),
                "complete".to_string(),
            ),
            Err(err) => (Vec::new(), format!("failed: {err}")),
        };
        ledger
            .append_at("download", url, &payload, &outcome_text, now)
            .map_err(|err| DownloadError::Ledger(err.to_string()))?;
        outcome
    }

    async fn fetch_to(&self, url: &str, dest: &Path) -> DownloadResult<u64> {
        let mut response = self
            .client
            .get_streaming(url)
            .await
            .map_err(|err| DownloadError::Network(err.to_string()))?;
        if !(200..300).contains(&response.status()) {
            return Err(DownloadError::BadStatus(response.status(), url.to_string()));
        }
        if let Some(parent) = dest.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let part = PathBuf::from(format!("{}.part", dest.display()));
        let mut file = std::fs::File::create(&part)?;
        let mut bytes: u64 = 0;
        while let Some(chunk) = response
            .next_chunk()
            .await
            .map_err(|err| DownloadError::Network(err.to_string()))?
        {
            file.write_all(&chunk)?;
            bytes += chunk.len() as u64;
        }
        file.flush()?;
        drop(file);
        std::fs::rename(&part, dest)?;
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use spiral_net::EgressPolicy;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    /// Serve `body` once with `status` from loopback; returns
    /// the URL and its ephemeral port.
    fn serve_bytes(status: u16, body: &'static [u8]) -> (String, u16) {
        let mut response = format!(
            "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .into_bytes();
        response.extend_from_slice(body);
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind loopback");
        let port = listener.local_addr().expect("addr").port();
        std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0u8; 8192];
                let _ = stream.read(&mut buf);
                let _ = stream.write_all(&response);
                let _ = stream.flush();
            }
        });
        (format!("http://127.0.0.1:{port}/file.bin"), port)
    }

    fn loopback_manager(port: u16) -> DownloadManager {
        let mut resolver = DnsResolver::new();
        let _ = resolver.init();
        let mut client = Client::new(resolver);
        client.set_egress_policy(Some(
            EgressPolicy::confined()
                .with_allowed_hosts(["127.0.0.1"])
                .with_allowed_ports([port])
                .with_loopback_allowed(true),
        ));
        DownloadManager::with_client(client)
    }

    fn temp_dest(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "spiral-download-test-{}-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir.join("file.bin")
    }

    #[test]
    fn suggested_filename_uses_last_segment() {
        assert_eq!(
            suggested_filename("https://example.org/a/b/report.pdf?x=1#y"),
            "report.pdf"
        );
        assert_eq!(suggested_filename("https://example.org/"), "download");
        assert_eq!(suggested_filename("https://example.org/a/.."), "download");
        assert_eq!(suggested_filename("https://example.org"), "example.org");
    }

    #[test]
    fn suggested_filename_collapses_hostile_traversal_segments() {
        // Windows separators and drive prefixes must not
        // survive into a `downloads_dir.join(name)` on any
        // platform (review blocker, PR #109 round 1).
        for hostile in [
            "http://host/\\..\\..\\evil.exe",
            "http://host/a/..\\..\\evil.exe",
            "http://host/C:evil.exe",
            "http://host/..%5cevil.exe",
        ] {
            let name = suggested_filename(hostile);
            assert!(!name.contains('/'), "{hostile} -> {name}");
            assert!(!name.contains('\\'), "{hostile} -> {name}");
            assert!(!name.contains(':'), "{hostile} -> {name}");
            assert_ne!(name, "..", "{hostile} -> {name}");
            assert_ne!(name, ".", "{hostile} -> {name}");
            // Joining stays inside the downloads directory.
            let joined = Path::new("/downloads").join(&name);
            assert_eq!(joined.parent(), Some(Path::new("/downloads")), "{hostile}");
        }
        assert_eq!(
            suggested_filename("http://host/\\..\\..\\evil.exe"),
            "evil.exe"
        );
        assert_eq!(suggested_filename("http://host/C:evil.exe"), "evil.exe");
    }

    #[tokio::test]
    async fn download_writes_file_and_records_complete() {
        let (url, port) = serve_bytes(200, b"hello downloads");
        let mut manager = loopback_manager(port);
        let dest = temp_dest("ok");
        let record = manager.download(&url, &dest).await.expect("download");
        assert_eq!(record.state, DownloadState::Complete);
        assert_eq!(record.bytes, 15);
        assert_eq!(std::fs::read(&dest).expect("file"), b"hello downloads");
        assert!(!Path::new(&format!("{}.part", dest.display())).exists());
        assert_eq!(manager.records().len(), 1);
    }

    #[tokio::test]
    async fn download_http_error_records_failed_without_file() {
        let (url, port) = serve_bytes(404, b"nope");
        let mut manager = loopback_manager(port);
        let dest = temp_dest("missing");
        assert!(manager.download(&url, &dest).await.is_err());
        assert!(!dest.exists());
        let record = &manager.records()[0];
        assert!(
            matches!(record.state, DownloadState::Failed(_)),
            "{record:?}"
        );
        assert_eq!(record.bytes, 0);
    }

    #[tokio::test]
    async fn confined_default_refuses_loopback() {
        let (url, _port) = serve_bytes(200, b"secret");
        let mut manager = DownloadManager::new().expect("manager");
        let dest = temp_dest("confined");
        assert!(manager.download(&url, &dest).await.is_err());
        assert!(!dest.exists());
    }

    #[tokio::test]
    async fn agent_driven_download_is_ledgered_after_outcome() {
        let (url, port) = serve_bytes(200, b"ledgered bytes");
        let dir =
            std::env::temp_dir().join(format!("spiral-download-ledger-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir");
        let runtime = AgentRuntime::open(dir.join("ledger.jsonl")).expect("runtime");
        let mut manager = loopback_manager(port);
        let dest = temp_dest("agent");
        let record = manager
            .download_agent_driven(&url, &dest, &runtime, 42)
            .await
            .expect("download");
        assert_eq!(record.state, DownloadState::Complete);
        assert_eq!(runtime.ledger().len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
