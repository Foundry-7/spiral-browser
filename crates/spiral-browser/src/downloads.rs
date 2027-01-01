//! Downloads (M3-02).
//!
//! A download fetches through the streaming client into a
//! private `.part` file and moves it into place only on a
//! complete 2xx body, so a failed transfer never leaves a
//! plausible-looking partial file at the destination. The move
//! never replaces an existing file (M3-21): a taken name gets a
//! ` (1)`, ` (2)`, … suffix, and the returned record names the
//! path actually written.
//!
//! Two clients, matching who started the transfer (M3-21):
//! user downloads use the same unconfined policy as the user's
//! own navigation (the page the user is downloading was already
//! fetched that way), while agent-driven downloads keep the
//! M2-10 egress confinement (loopback/private/link-local
//! destinations refused per hop, redirects included). Tests
//! inject an explicitly loopback-allowing client instead.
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
use spiral_network::{navigation_security_context, Client, CookieStore};
use thiserror::Error;
use tokio::sync::watch;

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
    #[error("download cancelled")]
    Cancelled,
}

pub type DownloadResult<T> = std::result::Result<T, DownloadError>;

/// Outcome of one download attempt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DownloadState {
    /// File landed at the destination with `bytes` bytes.
    Complete,
    /// Transfer failed; payload is the error's Display text.
    Failed(String),
    /// The user cancelled the transfer; nothing was saved.
    Cancelled,
}

/// Progress of a transfer in flight.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DownloadProgress {
    /// Bytes written to the `.part` file so far.
    pub bytes: u64,
    /// Declared response length, when the server gave one.
    pub total: Option<u64>,
}

/// The cancellation handle for one transfer (M3-63). The window
/// keeps a clone and calls [`DownloadCancel::cancel`]; the fetch
/// watches the same flag between chunks and while waiting for
/// the response, removes its `.part` file and stops promptly.
#[derive(Clone, Debug)]
pub struct DownloadCancel {
    cancelled: watch::Sender<bool>,
}

impl Default for DownloadCancel {
    fn default() -> Self {
        Self::new()
    }
}

impl DownloadCancel {
    /// A fresh, not-yet-cancelled handle.
    #[must_use]
    pub fn new() -> Self {
        Self {
            cancelled: watch::channel(false).0,
        }
    }

    /// Ask the transfer to stop; safe to call repeatedly.
    pub fn cancel(&self) {
        self.cancelled.send_replace(true);
    }

    /// Whether cancellation has been requested.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        *self.cancelled.borrow()
    }

    fn subscribe(&self) -> watch::Receiver<bool> {
        self.cancelled.subscribe()
    }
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
    safe_filename(url.split(['?', '#']).next().unwrap_or(url))
}

/// Longest file name saved, in bytes. File systems stop at 255; the
/// rest is room for the ` (1)` and `.part` additions.
const MAX_NAME_BYTES: usize = 200;

/// Characters that never belong in a file name: controls, the ones
/// Windows refuses, and invisible marks that reorder text, which can
/// make `exe.txt` out of a program.
fn is_unsafe_in_name(ch: char) -> bool {
    ch.is_control()
        || matches!(ch, '/' | '\\' | ':' | '<' | '>' | '"' | '|' | '?' | '*')
        || matches!(ch, '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}')
}

/// Reduce a name from a server to one plain file name that is safe
/// on every platform (see [`suggested_filename`]). `download` when
/// nothing usable is left.
#[must_use]
pub fn safe_filename(name: &str) -> String {
    // Split on '\\' too: Windows treats it as a separator, so a
    // traversal segment must collapse to its final component
    // here rather than survive into a `Path::join`.
    let last = name.rsplit(['/', '\\']).next().unwrap_or("").trim();
    // Drop a leading drive prefix (`C:`).
    let without_drive = match last.as_bytes() {
        [drive, b':', ..] if drive.is_ascii_alphabetic() => &last[2..],
        _ => last,
    };
    let replaced = without_drive.replace(is_unsafe_in_name, "_");
    let trimmed = |name: &str| {
        name.trim_matches(|ch: char| ch == '.' || ch.is_whitespace())
            .to_string()
    };
    let mut sanitised = trimmed(&replaced);
    if sanitised.len() > MAX_NAME_BYTES {
        // Shorten the stem, not a real extension.
        let (stem, extension) = match sanitised.rsplit_once('.') {
            Some((stem, extension)) if extension.len() <= 16 => (stem, format!(".{extension}")),
            _ => (sanitised.as_str(), String::new()),
        };
        let mut end = MAX_NAME_BYTES - extension.len();
        while !stem.is_char_boundary(end) {
            end -= 1;
        }
        sanitised = trimmed(&format!("{}{extension}", &stem[..end]));
    }
    if sanitised.is_empty() {
        "download".to_string()
    } else if is_windows_reserved(&sanitised) {
        // `CON`, `nul.txt`, `COM1.log`… name devices on Windows,
        // whatever the extension; prefix so the file is a file.
        format!("_{sanitised}")
    } else {
        sanitised
    }
}

/// Whether `name`'s stem (before the first `.`) is a Windows
/// reserved device name, case-insensitively.
fn is_windows_reserved(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name).trim_end();
    let upper = stem.to_ascii_uppercase();
    matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ((upper.starts_with("COM") || upper.starts_with("LPT"))
            && upper.len() == 4
            && upper.as_bytes()[3].is_ascii_digit()
            && upper.as_bytes()[3] != b'0')
}

/// The default downloads directory: `<home>/Downloads`, from
/// `HOME` (or `USERPROFILE` on Windows). `None` when neither is
/// set; callers then refuse to download rather than fall back
/// to the working directory (M3-21: a `.` default let a page URL
/// name and overwrite files wherever the binary was launched).
#[must_use]
pub fn default_downloads_dir() -> Option<PathBuf> {
    downloads_dir_from(std::env::var_os("HOME"), std::env::var_os("USERPROFILE"))
}

/// [`default_downloads_dir`] over explicit inputs, so the
/// refusal case is testable without touching the process
/// environment. Empty values count as unset.
fn downloads_dir_from(
    home: Option<std::ffi::OsString>,
    userprofile: Option<std::ffi::OsString>,
) -> Option<PathBuf> {
    let home = home
        .filter(|value| !value.is_empty())
        .or_else(|| userprofile.filter(|value| !value.is_empty()))?;
    Some(PathBuf::from(home).join("Downloads"))
}

/// The `n`th alternative name for `dest`: `name (n).ext`
/// (`name (n)` without an extension). `n == 0` is `dest`.
fn numbered(dest: &Path, n: u32) -> PathBuf {
    if n == 0 {
        return dest.to_path_buf();
    }
    let stem = dest
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_else(|| "download".to_string());
    let name = match dest.extension() {
        Some(ext) => format!("{stem} ({n}).{}", ext.to_string_lossy()),
        None => format!("{stem} ({n})"),
    };
    dest.with_file_name(name)
}

/// Largest suffix tried before a download is refused.
const MAX_NAME_ATTEMPTS: u32 = 1000;

/// Default `.part` removal after a successful hard link.
fn remove_part_file(path: &Path) -> std::io::Result<()> {
    std::fs::remove_file(path)
}

/// Move the finished `part` file to `dest` or its first free
/// numbered alternative, never replacing an existing file.
/// `hard_link` fails atomically when the target exists, so a
/// file created between check and move is not clobbered; on a
/// filesystem without hard links the fallback checks then
/// renames (a narrow race, documented).
///
/// Once the hard link succeeds the file has landed, so a
/// failing `remove_part` is best-effort only: it is logged and
/// the landed path is still returned, rather than reporting a
/// failure for a file that was written (M3-28).
fn place_without_clobber(
    part: &Path,
    dest: &Path,
    remove_part: fn(&Path) -> std::io::Result<()>,
) -> std::io::Result<PathBuf> {
    for n in 0..MAX_NAME_ATTEMPTS {
        let candidate = numbered(dest, n);
        match std::fs::hard_link(part, &candidate) {
            Ok(()) => {
                if let Err(err) = remove_part(part) {
                    log::warn!(
                        "download landed at {} but removing {} failed: {err}",
                        candidate.display(),
                        part.display()
                    );
                }
                return Ok(candidate);
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(_) => {
                if candidate.exists() {
                    continue;
                }
                std::fs::rename(part, &candidate)?;
                return Ok(candidate);
            }
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        format!(
            "no free name for {} after {MAX_NAME_ATTEMPTS} attempts",
            dest.display()
        ),
    ))
}

/// Per-process counter so concurrent downloads to one name never
/// share a `.part` file.
static PART_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Download state for the shell: records plus one client per
/// initiator (user: unconfined like navigation; agent: confined).
pub struct DownloadManager {
    user_client: Client<DnsResolver>,
    agent_client: Client<DnsResolver>,
    records: Vec<DownloadRecord>,
    /// Removes the finished `.part` after it is linked into
    /// place. A seam so tests can inject a removal failure
    /// without filesystem permission tricks (M3-28).
    remove_part: fn(&Path) -> std::io::Result<()>,
}

fn new_client() -> Result<Client<DnsResolver>, DownloadError> {
    let mut resolver = DnsResolver::new();
    resolver
        .init()
        .map_err(|err| DownloadError::Network(err.to_string()))?;
    Ok(Client::new(resolver))
}

impl DownloadManager {
    /// A manager whose user client matches the shell's own
    /// navigation policy (unconfined) and whose agent client is
    /// egress-confined (loopback and private destinations
    /// refused). Both clients share the given browser-owned
    /// cookie stores (M3-56, ADR 0046): user downloads send
    /// the user's cookies, agent downloads the agent store's,
    /// never each other's.
    pub fn new(
        user_cookies: std::sync::Arc<dyn CookieStore>,
        agent_cookies: std::sync::Arc<dyn CookieStore>,
    ) -> Result<Self, DownloadError> {
        let mut user_client = new_client()?;
        user_client.set_cookie_store(user_cookies);
        let mut agent_client = new_client()?;
        agent_client.set_cookie_store(agent_cookies);
        agent_client.confine_egress();
        Ok(Self {
            user_client,
            agent_client,
            records: Vec::new(),
            remove_part: remove_part_file,
        })
    }

    /// A manager over explicit clients (tests inject
    /// loopback-allowed policies).
    #[must_use]
    pub fn with_clients(
        user_client: Client<DnsResolver>,
        agent_client: Client<DnsResolver>,
    ) -> Self {
        Self {
            user_client,
            agent_client,
            records: Vec::new(),
            remove_part: remove_part_file,
        }
    }

    /// Every attempt, in order.
    #[must_use]
    pub fn records(&self) -> &[DownloadRecord] {
        &self.records
    }

    /// Download `url` to `dest`, or its first free numbered
    /// alternative (user-initiated: the user client's policy).
    /// Parent directories are created; the record's `dest` is
    /// the path actually written.
    pub async fn download(
        &mut self,
        url: &str,
        dest: impl AsRef<Path>,
        page_url: Option<&str>,
    ) -> DownloadResult<DownloadRecord> {
        let cancel = DownloadCancel::new();
        self.download_with_progress(url, dest, page_url, &cancel, |_| {})
            .await
    }

    /// Download `url` like [`Self::download`], reporting progress as
    /// chunks land and stopping promptly when `cancel` is used. A
    /// cancelled transfer removes its `.part` file and records
    /// [`DownloadState::Cancelled`]; the destination is never touched.
    pub async fn download_with_progress<F>(
        &mut self,
        url: &str,
        dest: impl AsRef<Path>,
        page_url: Option<&str>,
        cancel: &DownloadCancel,
        progress: F,
    ) -> DownloadResult<DownloadRecord>
    where
        F: FnMut(DownloadProgress),
    {
        self.download_with(
            Initiator::User,
            url,
            dest.as_ref(),
            page_url,
            cancel,
            progress,
        )
        .await
    }

    async fn download_with<F>(
        &mut self,
        initiator: Initiator,
        url: &str,
        dest: &Path,
        page_url: Option<&str>,
        cancel: &DownloadCancel,
        progress: F,
    ) -> DownloadResult<DownloadRecord>
    where
        F: FnMut(DownloadProgress),
    {
        let dest = dest.to_path_buf();
        match self
            .fetch_to(initiator, url, &dest, page_url, cancel, progress)
            .await
        {
            Ok((written, bytes)) => {
                let record = DownloadRecord {
                    url: url.to_string(),
                    dest: written,
                    bytes,
                    state: DownloadState::Complete,
                };
                self.records.push(record.clone());
                Ok(record)
            }
            Err(err) => {
                let state = match &err {
                    DownloadError::Cancelled => DownloadState::Cancelled,
                    _ => DownloadState::Failed(err.to_string()),
                };
                let record = DownloadRecord {
                    url: url.to_string(),
                    dest,
                    bytes: 0,
                    state,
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
        page_url: Option<&str>,
    ) -> DownloadResult<DownloadRecord> {
        let dest = dest.as_ref().to_path_buf();
        let cancel = DownloadCancel::new();
        let outcome = self
            .download_with(Initiator::Agent, url, &dest, page_url, &cancel, |_| {})
            .await;
        let ledger: &EgressLedger = runtime.ledger();
        // `complete` mirrors the gate's outcome vocabulary;
        // failures carry the error text so the audit shows
        // the attempt and why it did not land.
        let (payload, outcome_text): (Vec<u8>, String) = match &outcome {
            Ok(record) => (
                record.dest.to_string_lossy().into_owned().into_bytes(),
                "complete".to_string(),
            ),
            Err(err) => (Vec::new(), format!("failed: {err}")),
        };
        ledger
            .append_at("download", url, &payload, &outcome_text, now)
            .map_err(|err| DownloadError::Ledger(err.to_string()))?;
        outcome
    }

    async fn fetch_to<F>(
        &self,
        initiator: Initiator,
        url: &str,
        dest: &Path,
        page_url: Option<&str>,
        cancel: &DownloadCancel,
        mut progress: F,
    ) -> DownloadResult<(PathBuf, u64)>
    where
        F: FnMut(DownloadProgress),
    {
        let client = match initiator {
            Initiator::User => &self.user_client,
            Initiator::Agent => &self.agent_client,
        };
        // The page's own cookies ride along (M3-56 goal 6):
        // judge this fetch as a navigation started by the
        // page that offered the file, so SameSite sees that
        // page as initiator. A navigation-shaped context
        // (not a document one) keeps the fetch itself out
        // of mixed-content/CSP judging and sends no
        // Referer, matching a typed navigation to the file.
        let context = page_url
            .and_then(|value| spiral_core::Url::parse(value).ok())
            .map(|page| {
                let mut context = navigation_security_context(&page);
                context.navigation_initiator = Some(page);
                context
            });
        client.set_security_context(context);
        let mut cancel_rx = cancel.subscribe();
        if *cancel_rx.borrow() {
            return Err(DownloadError::Cancelled);
        }
        let mut response = tokio::select! {
            biased;
            _ = cancel_rx.changed() => return Err(DownloadError::Cancelled),
            result = client.get_streaming(url) => {
                result.map_err(|err| DownloadError::Network(err.to_string()))?
            }
        };
        if !(200..300).contains(&response.status()) {
            return Err(DownloadError::BadStatus(response.status(), url.to_string()));
        }
        let total = response
            .headers()
            .get("content-length")
            .and_then(|value| value.trim().parse::<u64>().ok());
        if let Some(parent) = dest.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let seq = PART_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let part = PathBuf::from(format!(
            "{}.{}-{seq}.part",
            dest.display(),
            std::process::id()
        ));
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&part)?;
        let mut bytes: u64 = 0;
        progress(DownloadProgress { bytes, total });
        // A failed or cancelled transfer removes its own `.part` file.
        let streamed: DownloadResult<()> = async {
            loop {
                if *cancel_rx.borrow() {
                    return Err(DownloadError::Cancelled);
                }
                let next = tokio::select! {
                    biased;
                    _ = cancel_rx.changed() => return Err(DownloadError::Cancelled),
                    chunk = response.next_chunk() => {
                        chunk.map_err(|err| DownloadError::Network(err.to_string()))?
                    }
                };
                let Some(chunk) = next else { break };
                file.write_all(&chunk)?;
                bytes += chunk.len() as u64;
                progress(DownloadProgress { bytes, total });
            }
            file.flush()?;
            Ok(())
        }
        .await;
        drop(file);
        if let Err(err) = streamed {
            let _ = std::fs::remove_file(&part);
            return Err(err);
        }
        let written = match place_without_clobber(&part, dest, self.remove_part) {
            Ok(path) => path,
            Err(err) => {
                let _ = std::fs::remove_file(&part);
                return Err(err.into());
            }
        };
        Ok((written, bytes))
    }
}

/// Who started a transfer, which picks the client policy.
#[derive(Clone, Copy, Debug)]
enum Initiator {
    User,
    Agent,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_file_names_become_one_plain_name() {
        for (given, safe) in [
            ("report.pdf", "report.pdf"),
            ("na\u{ef}ve plan?.txt", "na\u{ef}ve plan_.txt"),
            ("../../.ssh/authorized_keys", "authorized_keys"),
            ("..\\..\\C:evil.exe", "evil.exe"),
            ("/etc/passwd", "passwd"),
            (".bashrc", "bashrc"),
            ("a\0b\r\nc", "a_b__c"),
            ("invoice\u{202e}txt.exe", "invoice_txt.exe"),
            ("nul.txt", "_nul.txt"),
            ("..", "download"),
            ("folder/", "download"),
            ("", "download"),
        ] {
            assert_eq!(safe_filename(given), safe, "{given:?}");
        }
        let long = safe_filename(&format!("{}.tar", "\u{e9}".repeat(400)));
        assert!(
            long.len() <= MAX_NAME_BYTES && long.ends_with("\u{e9}.tar"),
            "{long}"
        );
    }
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

    /// Serve a response whose declared `Content-Length` is
    /// larger than the body actually written, then close the
    /// socket: the transfer fails mid-body (M3-28).
    fn serve_truncated_body(declared_len: usize, partial: &'static [u8]) -> (String, u16) {
        let mut response = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {declared_len}\r\nConnection: close\r\n\r\n"
        )
        .into_bytes();
        response.extend_from_slice(partial);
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

    /// Serve a response whose body arrives in `chunks`, with
    /// `delay` between them (M3-63).
    fn serve_chunked(
        chunks: &'static [&'static [u8]],
        delay: std::time::Duration,
    ) -> (String, u16) {
        let total: usize = chunks.iter().map(|chunk| chunk.len()).sum();
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind loopback");
        let port = listener.local_addr().expect("addr").port();
        std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0u8; 8192];
                let _ = stream.read(&mut buf);
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {total}\r\nConnection: close\r\n\r\n"
                );
                if stream.write_all(head.as_bytes()).is_err() {
                    return;
                }
                for (index, chunk) in chunks.iter().enumerate() {
                    if index > 0 {
                        std::thread::sleep(delay);
                    }
                    if stream.write_all(chunk).is_err() {
                        return;
                    }
                    let _ = stream.flush();
                }
            }
        });
        (format!("http://127.0.0.1:{port}/file.bin"), port)
    }

    /// `.part` remover that always fails, injected through the
    /// manager's seam (no permission tricks).
    fn failing_remove_part(_path: &Path) -> std::io::Result<()> {
        Err(std::io::Error::other("injected .part removal failure"))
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

    fn loopback_manager(port: u16) -> DownloadManager {
        DownloadManager::with_clients(loopback_client(port), loopback_client(port))
    }

    fn memory_cookies() -> std::sync::Arc<dyn CookieStore> {
        std::sync::Arc::new(crate::cookies::PersistentCookieStore::open(None))
    }

    fn part_files(dir: &Path) -> Vec<PathBuf> {
        std::fs::read_dir(dir)
            .expect("read dir")
            .filter_map(|entry| entry.ok().map(|entry| entry.path()))
            .filter(|path| path.extension().is_some_and(|ext| ext == "part"))
            .collect()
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
        let record = manager.download(&url, &dest, None).await.expect("download");
        assert_eq!(record.state, DownloadState::Complete);
        assert_eq!(record.bytes, 15);
        assert_eq!(record.dest, dest);
        assert_eq!(std::fs::read(&dest).expect("file"), b"hello downloads");
        assert!(part_files(dest.parent().expect("dir")).is_empty());
        assert_eq!(manager.records().len(), 1);
    }

    #[tokio::test]
    async fn download_never_overwrites_an_existing_file() {
        let dest = temp_dest("noclobber");
        std::fs::write(&dest, b"precious").expect("seed");
        let (url, port) = serve_bytes(200, b"first");
        let mut manager = loopback_manager(port);
        let first = manager.download(&url, &dest, None).await.expect("first");
        let (url, port) = serve_bytes(200, b"second");
        manager.user_client = loopback_client(port);
        let second = manager.download(&url, &dest, None).await.expect("second");
        assert_eq!(std::fs::read(&dest).expect("original"), b"precious");
        assert_eq!(first.dest, dest.with_file_name("file (1).bin"));
        assert_eq!(second.dest, dest.with_file_name("file (2).bin"));
        assert_eq!(std::fs::read(&first.dest).expect("first"), b"first");
        assert_eq!(std::fs::read(&second.dest).expect("second"), b"second");
        assert!(part_files(dest.parent().expect("dir")).is_empty());
    }

    #[test]
    fn downloads_dir_refuses_rather_than_falling_back() {
        use std::ffi::OsString;
        assert_eq!(downloads_dir_from(None, None), None);
        assert_eq!(
            downloads_dir_from(Some(OsString::new()), Some(OsString::new())),
            None
        );
        assert_eq!(
            downloads_dir_from(Some(OsString::from("/home/a")), None),
            Some(PathBuf::from("/home/a/Downloads"))
        );
        assert_eq!(
            downloads_dir_from(Some(OsString::new()), Some(OsString::from("C:/Users/a"))),
            Some(PathBuf::from("C:/Users/a").join("Downloads"))
        );
    }

    #[test]
    fn numbered_names_keep_the_extension() {
        let dest = Path::new("/d/report.tar.gz");
        assert_eq!(numbered(dest, 0), dest);
        assert_eq!(numbered(dest, 3), Path::new("/d/report.tar (3).gz"));
        assert_eq!(
            numbered(Path::new("/d/README"), 1),
            Path::new("/d/README (1)")
        );
    }

    #[test]
    fn suggested_filename_prefixes_windows_device_names() {
        assert_eq!(suggested_filename("http://h/CON"), "_CON");
        assert_eq!(suggested_filename("http://h/nul.txt"), "_nul.txt");
        assert_eq!(suggested_filename("http://h/com1.log"), "_com1.log");
        assert_eq!(suggested_filename("http://h/lpt9"), "_lpt9");
        assert_eq!(suggested_filename("http://h/com0.txt"), "com0.txt");
        assert_eq!(suggested_filename("http://h/console.txt"), "console.txt");
        assert_eq!(suggested_filename("http://h/computer.txt"), "computer.txt");
    }

    #[tokio::test]
    async fn download_http_error_records_failed_without_file() {
        let (url, port) = serve_bytes(404, b"nope");
        let mut manager = loopback_manager(port);
        let dest = temp_dest("missing");
        assert!(manager.download(&url, &dest, None).await.is_err());
        assert!(!dest.exists());
        let record = &manager.records()[0];
        assert!(
            matches!(record.state, DownloadState::Failed(_)),
            "{record:?}"
        );
        assert_eq!(record.bytes, 0);
    }

    #[tokio::test]
    async fn default_agent_client_refuses_loopback() {
        let (url, _port) = serve_bytes(200, b"secret");
        let mut manager =
            DownloadManager::new(memory_cookies(), memory_cookies()).expect("manager");
        let dir =
            std::env::temp_dir().join(format!("spiral-download-confined-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir");
        let runtime = AgentRuntime::open(dir.join("ledger.jsonl")).expect("runtime");
        let dest = temp_dest("confined");
        assert!(manager
            .download_agent_driven(&url, &dest, &runtime, 7, None)
            .await
            .is_err());
        assert!(!dest.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn default_user_client_matches_navigation_policy() {
        // The user's own download of a page they loaded is not
        // egress-confined (navigation is not): loopback works.
        let (url, _port) = serve_bytes(200, b"intranet page");
        let mut manager =
            DownloadManager::new(memory_cookies(), memory_cookies()).expect("manager");
        let dest = temp_dest("user");
        let record = manager
            .download(&url, &dest, None)
            .await
            .expect("user download");
        assert_eq!(std::fs::read(&record.dest).expect("file"), b"intranet page");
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
            .download_agent_driven(&url, &dest, &runtime, 42, None)
            .await
            .expect("download");
        assert_eq!(record.state, DownloadState::Complete);
        assert_eq!(runtime.ledger().len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn interrupted_download_leaves_no_files() {
        // The fixture declares 100 bytes, sends a partial body,
        // then closes: the transfer fails mid-body and must
        // leave neither the destination nor the `.part` file.
        let (url, port) = serve_truncated_body(100, b"partial");
        let mut manager = loopback_manager(port);
        let dest = temp_dest("interrupted");
        assert!(manager.download(&url, &dest, None).await.is_err());
        assert!(!dest.exists(), "destination must not exist");
        assert!(
            part_files(dest.parent().expect("dir")).is_empty(),
            ".part file must be cleaned up"
        );
        let record = &manager.records()[0];
        assert!(
            matches!(record.state, DownloadState::Failed(_)),
            "{record:?}"
        );
        assert_eq!(record.bytes, 0);
    }

    #[tokio::test]
    async fn agent_download_to_numbered_name_ledgers_written_path() {
        let (url, port) = serve_bytes(200, b"numbered bytes");
        let dir = std::env::temp_dir().join(format!(
            "spiral-download-numbered-ledger-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir");
        let runtime = AgentRuntime::open(dir.join("ledger.jsonl")).expect("runtime");
        let mut manager = loopback_manager(port);
        let dest = temp_dest("agent-numbered");
        std::fs::write(&dest, b"precious").expect("seed");
        let record = manager
            .download_agent_driven(&url, &dest, &runtime, 43, None)
            .await
            .expect("download");
        let written = dest.with_file_name("file (1).bin");
        assert_eq!(record.state, DownloadState::Complete);
        assert_eq!(record.dest, written);
        assert_eq!(std::fs::read(&dest).expect("original"), b"precious");
        assert_eq!(std::fs::read(&written).expect("written"), b"numbered bytes");
        // The ledger stores only the payload digest, so use a
        // scratch ledger as the digest oracle for both paths:
        // the download entry must digest the path actually
        // written, not the requested destination.
        let oracle = EgressLedger::open(dir.join("oracle.jsonl")).expect("oracle ledger");
        let written_text = written.to_string_lossy().into_owned();
        let dest_text = dest.to_string_lossy().into_owned();
        let written_digest = oracle
            .append_at("download", &url, written_text.as_bytes(), "complete", 1)
            .expect("oracle written")
            .payload_sha256;
        let dest_digest = oracle
            .append_at("download", &url, dest_text.as_bytes(), "complete", 2)
            .expect("oracle dest")
            .payload_sha256;
        assert_ne!(written_digest, dest_digest);
        let entries = runtime.ledger().entries().expect("entries");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].kind, "download");
        assert_eq!(entries[0].outcome, "complete");
        assert_eq!(entries[0].payload_sha256, written_digest);
        assert_ne!(entries[0].payload_sha256, dest_digest);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn landed_file_with_stuck_part_is_recorded_complete() {
        // The hard link lands the file, then the injected
        // remover fails: the download is still Complete at the
        // real destination, with the stuck `.part` left behind.
        let (url, port) = serve_bytes(200, b"landed bytes");
        let mut manager = loopback_manager(port);
        manager.remove_part = failing_remove_part;
        let dest = temp_dest("stuck-part");
        let record = manager
            .download(&url, &dest, None)
            .await
            .expect("landed download must succeed despite the stuck .part");
        assert_eq!(record.state, DownloadState::Complete);
        assert_eq!(record.dest, dest);
        assert_eq!(record.bytes, 12);
        assert_eq!(std::fs::read(&dest).expect("file"), b"landed bytes");
        assert_eq!(manager.records().len(), 1);
        assert_eq!(manager.records()[0].state, DownloadState::Complete);
        assert_eq!(manager.records()[0].dest, dest);
        let parts = part_files(dest.parent().expect("dir"));
        assert_eq!(parts.len(), 1, "stuck .part remains: {parts:?}");
        let _ = std::fs::remove_dir_all(dest.parent().expect("dir"));
    }

    #[tokio::test]
    async fn progress_reports_bytes_and_declared_total() {
        let (url, port) = serve_chunked(
            &[b"first-", b"second-chunk"],
            std::time::Duration::from_millis(20),
        );
        let mut manager = loopback_manager(port);
        let dest = temp_dest("progress");
        let cancel = DownloadCancel::new();
        let mut seen = Vec::new();
        let record = manager
            .download_with_progress(&url, &dest, None, &cancel, |progress| {
                seen.push(progress);
            })
            .await
            .expect("download");
        assert_eq!(record.state, DownloadState::Complete);
        assert_eq!(record.bytes, 18);
        assert_eq!(seen[0].bytes, 0);
        assert!(seen.iter().all(|progress| progress.total == Some(18)));
        let last = seen.last().expect("progress reported");
        assert_eq!(last.bytes, 18);
        assert_eq!(std::fs::read(&dest).expect("file"), b"first-second-chunk");
    }

    #[tokio::test]
    async fn cancel_before_start_saves_nothing() {
        let (url, port) = serve_bytes(200, b"never written");
        let mut manager = loopback_manager(port);
        let dest = temp_dest("cancel-before");
        let cancel = DownloadCancel::new();
        cancel.cancel();
        let err = manager
            .download_with_progress(&url, &dest, None, &cancel, |_| {})
            .await
            .expect_err("cancelled before start");
        assert!(matches!(err, DownloadError::Cancelled));
        assert!(!dest.exists());
        assert!(part_files(dest.parent().expect("dir")).is_empty());
        assert_eq!(manager.records().len(), 1);
        assert_eq!(manager.records()[0].state, DownloadState::Cancelled);
        assert_eq!(manager.records()[0].bytes, 0);
    }

    #[tokio::test]
    async fn cancel_mid_stream_removes_the_part_file() {
        let (url, port) = serve_chunked(
            &[b"first-chunk", b"never-arrives"],
            std::time::Duration::from_secs(5),
        );
        let mut manager = loopback_manager(port);
        let dest = temp_dest("cancel-mid");
        let cancel = DownloadCancel::new();
        let signal = cancel.clone();
        let mut seen_bytes = Vec::new();
        let result = manager
            .download_with_progress(&url, &dest, None, &cancel, |progress| {
                seen_bytes.push(progress.bytes);
                if progress.bytes > 0 {
                    signal.cancel();
                }
            })
            .await;
        assert!(matches!(result, Err(DownloadError::Cancelled)));
        assert!(seen_bytes.iter().any(|bytes| *bytes > 0));
        assert!(!dest.exists());
        assert!(part_files(dest.parent().expect("dir")).is_empty());
        assert_eq!(manager.records().len(), 1);
        assert_eq!(manager.records()[0].state, DownloadState::Cancelled);
        assert_eq!(manager.records()[0].bytes, 0);
    }
}
