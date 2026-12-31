//! Per-site renderer process host (hybrid isolation, ADR 0008).
//!
//! Untrusted web content never renders in the browser process:
//! [`RendererHost`] spawns one renderer process per site
//! (scheme + host + effective port) over the `spiral-ipc`
//! platform transport (Unix socket on Unix, named pipe on
//! Windows), performs the `Hello` handshake the transport layer
//! already defines ([`HelloMessage`]: the renderer names its tab,
//! protocol version, and viewport; the host validates all three
//! before sending anything else), and then routes that tab's
//! navigation to the site's process. A second tab on the same
//! site reuses the live process; a different site spawns its own.
//!
//! Trusted surfaces stay in-process by explicit classification:
//! `about:` URLs and hosts the caller names as trusted (agent
//! workspaces, browser UI) classify as
//! [`IsolationClass::SharedTrusted`] and are never spawned.
//! Everything else — including URLs that fail to parse —
//! classifies as [`IsolationClass::PerSiteProcess`]. The default
//! is isolation, and the classification is a pure function
//! ([`classify_url`]) so the policy is testable without spawning
//! anything.
//!
//! Outbound messages for a renderer sit in a bounded queue
//! ([`OUTBOUND_CAPACITY`]) drained by [`RendererHost::flush`]: the
//! queue applies backpressure to the caller (a full queue is an
//! error, never unbounded growth), complementing the transports'
//! own awaited sends.
//!
//! The renderer program is `spiral-renderer`
//! (`src/bin/spiral-renderer.rs`): it connects, handshakes, and
//! answers navigations over IPC. Since M3-19 slice 1 it runs the
//! real fetch → parse → layout → paint pipeline inside the
//! renderer process and returns finished RGBA frames
//! (`RendererToBrowser::Frame`, protocol version 3); this module
//! owns the process lifecycle and isolation behaviour M2-13
//! requires, plus spawn/handshake validation.
//! Every renderer is spawned confined through
//! `spiral_sandbox::confinement::spawn::spawn_confined` (M3-08,
//! ADR 0037): macOS Seatbelt (deny-default renderer preset,
//! M3-25), the Linux Landlock/seccomp supervisor, or the
//! Windows AppContainer supervisor (ADR 0028), with a
//! per-renderer scratch directory under the runtime directory
//! as the writable root and the profile directory (when the
//! host has one) as the only other writable root. A spawn the
//! platform applicator refuses is an error here and starts
//! nothing — the host never falls back to an unconfined
//! `Command` spawn.
//!
//! Since M3-34 (ADR 0039) a renderer never dials: each spawn also
//! gets a socket broker channel (a second unix socket / named pipe,
//! granted to the sandbox like the main one, authenticated by a
//! per-spawn token on the renderer's argv). The host serves it on
//! a task ([`crate::broker::serve_broker`]) and opens the tab's
//! navigation grant for each `Navigate`/`Reload` it sends,
//! completing one per `NavigateComplete` and revoking them on tab
//! close.

#[cfg(any(unix, windows))]
use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[cfg(any(unix, windows))]
use log::warn;

#[cfg(any(unix, windows))]
use spiral_core::{BrowserToRenderer, HelloMessage, RendererToBrowser};
use spiral_core::{Error, IPCMessage, Result, TabId, Url};
#[cfg(any(unix, windows))]
use spiral_ipc::IpcTransport;
use spiral_net::EgressPolicy;
use spiral_network::{CookieJar, CookieStore, LocalCookieStore};
#[cfg(any(unix, windows))]
use spiral_sandbox::confinement::spawn::spawn_confined_child;
#[cfg(any(unix, windows))]
use spiral_socket_handoff::HandoffChannel;

#[cfg(any(unix, windows))]
use crate::broker::{new_token, serve_broker, BrokerPolicy, NavigationGrants};
use crate::local_network::{Initiator, LocalNetworkAccess};
use crate::storage_ipc::serve_storage_connection;
#[cfg(any(unix, windows))]
use spiral_sandbox::{ConfinementProfile, NetworkAccess};
use spiral_storage::{ProfileMode, StorageEngine};

#[cfg(windows)]
use spiral_ipc::pipe::PipeListener;
#[cfg(unix)]
use spiral_ipc::unix::UnixListener;

/// Process-wide pipe sequence: Windows pipe names must be unique
/// per spawn across every `RendererHost` instance in the process
/// (the per-instance counter restarts at 1 for each host, and pipe
/// names ignore the per-host runtime directory).
#[cfg(windows)]
static PIPE_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Maximum queued outbound messages per renderer before
/// [`RendererHost::queue_message`] refuses more (backpressure).
pub const OUTBOUND_CAPACITY: usize = 64;

/// How long a spawned renderer may take to accept the connection
/// and complete the `Hello` handshake before the spawn is refused
/// and the child killed.
pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);

/// How long a spawned renderer may take to connect its socket
/// broker channel. Generous: the renderer connects it after the
/// main handshake, and the Windows applicator's first spawn is
/// slow (ADR 0028); an idle broker endpoint costs nothing.
pub const BROKER_ACCEPT_TIMEOUT: Duration = Duration::from_secs(60);

/// Default grace period before an idle renderer (no attached tabs)
/// is shut down. Short enough to keep back/forward reuse snappy while
/// reclaiming unused processes promptly.
pub const DEFAULT_IDLE_GRACE_PERIOD: Duration = Duration::from_secs(5);

/// Default cap on concurrent live renderer processes per host.
pub const DEFAULT_MAX_RENDERERS: usize = 4;

/// Maximum crashes for one site within [`CRASH_LOOP_WINDOW`] before
/// the host refuses to keep restarting it.
pub const CRASH_LOOP_LIMIT: usize = 3;

/// Sliding window for [`CRASH_LOOP_WINDOW`].
pub const CRASH_LOOP_WINDOW: Duration = Duration::from_secs(30);

/// Typed classification of a renderer host failure so callers
/// never have to guess from error message substrings (M3-60).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RendererFailureKind {
    /// An active renderer process exited or closed its IPC channel.
    ProcessStopped,
    /// Repeated crashes for the site exceeded [`CRASH_LOOP_LIMIT`].
    CrashLoop,
}

/// Where a URL's content is allowed to render.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IsolationClass {
    /// A dedicated per-site renderer process (untrusted content).
    PerSiteProcess,
    /// A shared in-process typed context (trusted surfaces only:
    /// `about:` pages and caller-trusted hosts).
    SharedTrusted,
}

/// The one trusted-hosts list every shell surface uses
/// (M3-54 goal 4): the window's host worker, the
/// `BrowserShell` event loop, and page-started navigation
/// checks all classify against this single list, so the
/// trusted set cannot drift between paths. Empty today:
/// only the built-in `about:`/`spiral-fixture://` schemes
/// are shared-trusted (see [`classify_url`]).
pub const SHARED_TRUSTED_HOSTS: &[&str] = &[];

/// [`SHARED_TRUSTED_HOSTS`] owned, for `RendererHost::new`
/// call sites that take the list by value.
#[must_use]
pub fn shared_trusted_hosts() -> Vec<String> {
    SHARED_TRUSTED_HOSTS
        .iter()
        .map(|host| (*host).to_string())
        .collect()
}

/// Classify `url` for isolation.
///
/// `about:` and `spiral-fixture://` URLs (trusted in-tree
/// surfaces: built-in pages and the named fixture corpus) and
/// URLs whose host exactly matches an entry of `trusted_hosts`
/// (case-insensitive) are shared-trusted. Everything else is a
/// per-site process — including empty, unparseable, and
/// non-network URLs. Failing closed here means a classification
/// bug can over-isolate, never under-isolate.
#[must_use]
pub fn classify_url(url: &str, trusted_hosts: &[String]) -> IsolationClass {
    let Ok(parsed) = Url::parse(url) else {
        return IsolationClass::PerSiteProcess;
    };
    if parsed.scheme() == "about" || parsed.scheme() == "spiral-fixture" {
        return IsolationClass::SharedTrusted;
    }
    if let Some(host) = parsed.host_str() {
        let host = host.to_ascii_lowercase();
        if trusted_hosts
            .iter()
            .any(|trusted| trusted.eq_ignore_ascii_case(&host))
        {
            return IsolationClass::SharedTrusted;
        }
    }
    IsolationClass::PerSiteProcess
}

/// The site key identifying a renderer process: scheme, host, and
/// effective port (explicit or the scheme default). `None` when
/// the URL has no usable host; callers fall back to a per-tab key
/// (see [`RendererHost::ensure_renderer`]).
#[must_use]
pub fn site_key(url: &str) -> Option<String> {
    let parsed = Url::parse(url).ok()?;
    let host = parsed.host_str()?;
    if host.is_empty() {
        return None;
    }
    let port = parsed.port_or_known_default().unwrap_or(0);
    Some(format!(
        "{}://{}:{port}",
        parsed.scheme(),
        host.to_ascii_lowercase()
    ))
}

/// Fail-closed cross-site initiator sentinel: when a renderer's
/// claimed `redirecting_url` does not match its own spawn site,
/// the browser substitutes this so SameSite=Strict cookies are
/// never released on a forged claim.
pub(crate) const CROSS_SITE_INITIATOR: &str = "http://initiator.invalid/";

/// Validate a renderer-reported `redirecting_url` against the
/// reporting renderer's `current_site`. Returns `redirecting_url`
/// only when its site key matches `current_site`; otherwise fails
/// closed to [`CROSS_SITE_INITIATOR`] (M3-37).
#[must_use]
pub(crate) fn redirect_initiator(current_site: &str, redirecting_url: &str) -> String {
    if site_key(redirecting_url).as_deref() == Some(current_site) {
        redirecting_url.to_string()
    } else {
        CROSS_SITE_INITIATOR.to_string()
    }
}

/// Compute the navigation initiator to carry across a renderer swap
/// on `NavigationRedirect` without laundering an earlier cross-site
/// initiator into a same-site one.
///
/// - If `redirecting_url` fails [`redirect_initiator`] against
///   `current_site`, fails closed to [`CROSS_SITE_INITIATOR`].
/// - If the chain started with `None` (typed address bar), the first
///   cross-origin hop records the validated `redirecting_url`.
/// - If the chain already has an initiator `orig`, it survives as
///   `orig` only while `redirecting_url` remains same-site with `orig`;
///   once the chain crosses a site boundary it fails closed to
///   [`CROSS_SITE_INITIATOR`] so `A -> B -> A` or
///   `attacker -> www.victim -> victim` cannot re-samesite Strict
///   cookies.
#[must_use]
pub(crate) fn next_chain_initiator(
    current_site: &str,
    redirecting_url: &str,
    chain_initiator: Option<&str>,
) -> String {
    let hop = redirect_initiator(current_site, redirecting_url);
    if hop == CROSS_SITE_INITIATOR {
        return CROSS_SITE_INITIATOR.to_string();
    }
    let Some(orig) = chain_initiator else {
        return hop;
    };
    let (Ok(orig_url), Ok(hop_url)) = (Url::parse(orig), Url::parse(&hop)) else {
        return CROSS_SITE_INITIATOR.to_string();
    };
    if spiral_network::policy::is_same_site(&orig_url, &hop_url) {
        orig.to_string()
    } else {
        CROSS_SITE_INITIATOR.to_string()
    }
}

enum InitialNavigation {
    None,
    Navigate { max_redirects: u8 },
}

/// What an [`RendererHost::ensure_renderer`] call did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnsureOutcome {
    /// A new renderer process was spawned and completed the
    /// handshake for this site.
    Spawned {
        /// The site the process serves.
        site: String,
        /// The tab bound to the process by the handshake.
        tab_id: TabId,
    },
    /// The site's existing renderer process was reused and sent
    /// the navigation.
    Reused {
        /// The site the process serves.
        site: String,
        /// The tab navigated on the existing process.
        tab_id: TabId,
    },
    /// The URL classified shared-trusted; no process was spawned.
    SharedTrusted {
        /// The tab that stays in-process.
        tab_id: TabId,
    },
}

/// Live state behind [`RendererHost`] on Unix and Windows.
#[cfg(any(unix, windows))]
struct HostState {
    renderers: HashMap<String, RendererHandle>,
    tab_sites: HashMap<TabId, String>,
    spawn_counter: u64,
    crash_history: HashMap<String, Vec<std::time::Instant>>,
    recently_died: Vec<String>,
    last_failure_kind: Option<RendererFailureKind>,
}

/// One spawned renderer process and its IPC endpoint.
#[cfg(any(unix, windows))]
struct RendererHandle {
    /// Unix socket path (removed on teardown); absent on Windows,
    /// where the endpoint is a named pipe with no filesystem file.
    #[cfg(unix)]
    socket_path: PathBuf,
    /// Per-renderer scratch directory (the profile's writable
    /// root), removed on teardown best-effort.
    scratch_dir: PathBuf,
    /// The endpoint argument handed to the renderer: a socket
    /// path on Unix, a `\\.\pipe\…` name on Windows. Retained
    /// for diagnostics; only the Windows teardown path reads it
    /// (named pipes have no file to clean up), hence the
    /// underscore on Unix builds.
    _endpoint: String,
    /// The confined child from `spawn_confined` (`std`, not
    /// tokio: the applicator returns a std handle — on Windows
    /// the supervisor process, on Linux the confined program
    /// itself after the supervisor's exec, on macOS the
    /// `sandbox-exec` child). Kill/wait are synchronous; the
    /// child is killed and reaped only on teardown paths.
    child: std::process::Child,
    transport: Box<dyn IpcTransport>,
    queued: VecDeque<IPCMessage>,
    /// Navigations this renderer may dial for (M3-34).
    grants: NavigationGrants,
    /// The task serving this renderer's socket broker channel;
    /// aborted on teardown.
    broker: tokio::task::JoinHandle<()>,
    /// The task serving this renderer's page-storage channel
    /// (M3-10); aborted on teardown.
    storage: tokio::task::JoinHandle<()>,
    /// The broker socket path (Unix; removed on teardown).
    #[cfg(unix)]
    broker_path: PathBuf,
    /// The storage socket path (Unix; removed on teardown).
    #[cfg(unix)]
    storage_path: PathBuf,
    /// When the last attached tab left this renderer (for idle
    /// grace-period reaping); `None` while at least one tab uses it.
    idle_since: Option<std::time::Instant>,
}

/// The page-storage endpoint a spawned renderer connects to,
/// before it has connected (M3-10).
#[cfg(any(unix, windows))]
enum StorageListener {
    #[cfg(unix)]
    Unix(tokio::net::UnixListener),
    #[cfg(windows)]
    Pipe(tokio::net::windows::named_pipe::NamedPipeServer),
}

#[cfg(any(unix, windows))]
async fn serve_storage_listener(
    listener: StorageListener,
    token: String,
    grants: NavigationGrants,
    engine: Arc<Mutex<StorageEngine>>,
) {
    match listener {
        #[cfg(unix)]
        StorageListener::Unix(listener) => {
            match tokio::time::timeout(BROKER_ACCEPT_TIMEOUT, listener.accept()).await {
                Ok(Ok((mut stream, _))) => {
                    if let Err(err) =
                        serve_storage_connection(&mut stream, &token, grants, engine).await
                    {
                        warn!("renderer storage channel closed: {err}");
                    }
                }
                Ok(Err(err)) => warn!("renderer storage accept failed: {err}"),
                Err(_) => warn!(
                    "renderer did not connect its storage channel within {BROKER_ACCEPT_TIMEOUT:?}"
                ),
            }
        }
        #[cfg(windows)]
        StorageListener::Pipe(server) => {
            match tokio::time::timeout(BROKER_ACCEPT_TIMEOUT, server.connect()).await {
                Ok(Ok(())) => {
                    let mut stream = server;
                    if let Err(err) =
                        serve_storage_connection(&mut stream, &token, grants, engine).await
                    {
                        warn!("renderer storage channel closed: {err}");
                    }
                }
                Ok(Err(err)) => warn!("renderer storage connect failed: {err}"),
                Err(_) => warn!(
                    "renderer did not connect its storage channel within {BROKER_ACCEPT_TIMEOUT:?}"
                ),
            }
        }
    }
}

/// The broker endpoint a spawned renderer connects to, before it
/// has connected.
#[cfg(any(unix, windows))]
enum BrokerListener {
    #[cfg(unix)]
    Unix(tokio::net::UnixListener),
    #[cfg(windows)]
    Pipe(tokio::net::windows::named_pipe::NamedPipeServer),
}

#[cfg(any(unix, windows))]
impl BrokerListener {
    /// Accept the renderer's one connection. On Windows the
    /// channel duplicates sockets into `renderer_pid`, which the
    /// sandbox launcher reported (never a pid the renderer claims).
    async fn accept(self, renderer_pid: u32) -> std::io::Result<HandoffChannel> {
        match self {
            #[cfg(unix)]
            BrokerListener::Unix(listener) => {
                let _ = renderer_pid;
                let (stream, _) = listener.accept().await?;
                Ok(HandoffChannel::new(stream))
            }
            #[cfg(windows)]
            BrokerListener::Pipe(server) => {
                server.connect().await?;
                Ok(HandoffChannel::new(server, Some(renderer_pid)))
            }
        }
    }
}

/// The listening endpoint a spawned renderer connects to: a Unix
/// domain socket file on Unix, a named pipe on Windows. Accepting
/// yields a boxed transport so the spawn/handshake code below is
/// platform-neutral.
#[cfg(any(unix, windows))]
enum PlatformListener {
    #[cfg(unix)]
    Unix(UnixListener),
    #[cfg(windows)]
    Pipe(PipeListener),
}

#[cfg(any(unix, windows))]
impl PlatformListener {
    /// Windows only: raw handle value of the pipe server
    /// instance in this process (see `PipeListener::instance_handle`).
    #[cfg(windows)]
    async fn instance_handle(&self) -> Option<u64> {
        match self {
            PlatformListener::Pipe(listener) => listener.instance_handle().await,
        }
    }

    async fn accept(&self) -> Result<Box<dyn IpcTransport>> {
        match self {
            #[cfg(unix)]
            PlatformListener::Unix(listener) => Ok(Box::new(listener.accept().await?)),
            #[cfg(windows)]
            PlatformListener::Pipe(listener) => Ok(Box::new(listener.accept().await?)),
        }
    }
}

/// Owns the per-site renderer processes for a browser session.
///
/// Spawn is supported on Unix (socket file under `runtime_dir`)
/// and Windows (named pipe). Off those platforms the host fails
/// closed: classification still works, spawning returns an error
/// and starts nothing.
pub struct RendererHost {
    #[cfg(any(unix, windows))]
    program: PathBuf,
    /// Per-profile directory handed to spawned renderers as
    /// `--profile-dir` (M3-22: the persistent HSTS store lives
    /// beside the profile history). `None` keeps renderer
    /// security state in-memory only.
    #[cfg(any(unix, windows))]
    profile_dir: Option<PathBuf>,
    /// Per-host runtime directory: socket files (Unix) and every
    /// renderer's scratch directory (all platforms) live under it,
    /// so two hosts in one process never share a path.
    #[cfg(any(unix, windows))]
    runtime_dir: PathBuf,
    trusted_hosts: Vec<String>,
    /// Egress policy the socket broker applies to every resolved
    /// address set (M3-34). `None` (the default) matches the
    /// renderer's previous unrestricted client.
    broker_egress: Option<EgressPolicy>,
    /// Local Network Access permissions every renderer's broker
    /// consults. The default has no user to ask and refuses.
    local_network: LocalNetworkAccess,
    /// Browser-owned cookie store every renderer's broker
    /// mediates through (M3-56, ADR 0046). Defaults to a
    /// private in-memory jar; the shell installs the
    /// profile's persistent store.
    cookie_store: Arc<dyn CookieStore>,
    /// Display scale factor sent with the spawn-time
    /// `Resize` (M3-53): the shell sets it from its
    /// window; agent hosts keep the default 1.0.
    viewport_scale: f32,
    /// How long an idle renderer (no attached tabs) stays alive
    /// for quick back/forward reuse before being shut down.
    idle_grace_period: Duration,
    /// Maximum concurrent live renderer processes for this host.
    max_renderers: usize,
    /// Maximum crashes for one site within `crash_window` before
    /// restarting is refused.
    crash_limit: usize,
    /// Sliding window for crash-loop detection.
    crash_window: Duration,
    /// Browser-owned origin-partitioned storage engine shared by
    /// every renderer's page-storage channel (M3-10).
    storage: Arc<Mutex<StorageEngine>>,
    /// Browser-only storage snapshot path under the profile
    /// root (never under `profile_dir`, which renderers can
    /// read and write). Configured by the shell through
    /// [`RendererHost::set_storage_profile_root`].
    storage_snapshot_path: Option<PathBuf>,
    #[cfg(any(unix, windows))]
    state: HostState,
}

impl RendererHost {
    /// Create a host that spawns `program` (the renderer binary)
    /// with IPC sockets under `runtime_dir` (created if needed).
    ///
    /// # Errors
    ///
    /// Returns [`Error::Io`] when the runtime directory cannot be
    /// created.
    pub fn new(
        program: impl AsRef<Path>,
        runtime_dir: impl AsRef<Path>,
        trusted_hosts: Vec<String>,
        profile_dir: Option<PathBuf>,
    ) -> Result<Self> {
        std::fs::create_dir_all(runtime_dir.as_ref())?;
        let storage_snapshot_path: Option<PathBuf> = None;
        let storage = StorageEngine::new(ProfileMode::Persistent);
        #[cfg(not(any(unix, windows)))]
        let _ = (program.as_ref(), &storage_snapshot_path);
        #[cfg(any(unix, windows))]
        let state = HostState {
            renderers: HashMap::new(),
            tab_sites: HashMap::new(),
            spawn_counter: 0,
            crash_history: HashMap::new(),
            recently_died: Vec::new(),
            last_failure_kind: None,
        };
        Ok(Self {
            #[cfg(any(unix, windows))]
            program: program.as_ref().to_path_buf(),
            #[cfg(any(unix, windows))]
            profile_dir,
            #[cfg(any(unix, windows))]
            runtime_dir: runtime_dir.as_ref().to_path_buf(),
            trusted_hosts,
            broker_egress: None,
            local_network: LocalNetworkAccess::default(),
            cookie_store: Arc::new(LocalCookieStore::new(CookieJar::new())),
            viewport_scale: 1.0,
            idle_grace_period: DEFAULT_IDLE_GRACE_PERIOD,
            max_renderers: DEFAULT_MAX_RENDERERS,
            crash_limit: CRASH_LOOP_LIMIT,
            crash_window: CRASH_LOOP_WINDOW,
            storage: Arc::new(Mutex::new(storage)),
            storage_snapshot_path,
            #[cfg(any(unix, windows))]
            state,
        })
    }

    /// Set the storage engine's profile mode (M3-10): the shell
    /// installs the ephemeral mode for disposable windows so every
    /// area is scoped to the tab session and never snapshotted.
    /// The default is the persistent profile; the persistent-mode
    /// snapshot in the profile directory is loaded at construction.
    pub fn set_storage_profile(&mut self, profile: ProfileMode) {
        let config = *self
            .storage
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .config();
        let mut engine = StorageEngine::with_config(profile, config)
            .expect("existing quota configuration stays valid");
        if profile == ProfileMode::Persistent {
            if let Some(path) = &self.storage_snapshot_path {
                load_storage_snapshot(path, &mut engine);
            }
        }
        *self
            .storage
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = engine;
    }

    /// Point the durable storage snapshot at the browser-only
    /// profile root (never a renderer-readable directory), and
    /// load it when the profile is persistent.
    pub fn set_storage_profile_root(&mut self, root: Option<PathBuf>) {
        self.storage_snapshot_path = root.map(|dir| dir.join("storage.postcard"));
        let Some(path) = &self.storage_snapshot_path else {
            return;
        };
        let mut engine = self
            .storage
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if engine.profile() == ProfileMode::Persistent {
            load_storage_snapshot(path, &mut engine);
        }
    }

    /// Persist the durable storage pool to the profile snapshot
    /// path when one is configured. Ephemeral profiles refuse
    /// snapshots, so this is a no-op for them.
    pub fn persist_storage(&self) {
        let Some(path) = &self.storage_snapshot_path else {
            return;
        };
        let engine = self
            .storage
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let bytes = match engine.snapshot() {
            Ok(bytes) => bytes,
            Err(err) => {
                log::debug!("storage snapshot skipped: {err}");
                return;
            }
        };
        if let Some(parent) = path.parent() {
            if let Err(err) = std::fs::create_dir_all(parent) {
                log::warn!("storage snapshot directory {}: {err}", parent.display());
                return;
            }
        }
        let tmp = path.with_extension("postcard.tmp");
        if let Err(err) = std::fs::write(&tmp, &bytes) {
            log::warn!("storage snapshot write {}: {err}", tmp.display());
            return;
        }
        if let Err(err) = std::fs::rename(&tmp, path) {
            log::warn!(
                "storage snapshot rename {} -> {}: {err}",
                tmp.display(),
                path.display()
            );
            let _ = std::fs::remove_file(&tmp);
        }
    }

    /// Set the egress policy the socket broker enforces for
    /// renderers spawned from now on (M3-34).
    pub fn set_broker_egress_policy(&mut self, policy: Option<EgressPolicy>) {
        self.broker_egress = policy;
    }

    /// Use the shell's Local Network Access permissions for renderers
    /// spawned from now on.
    pub fn set_local_network_access(&mut self, permissions: LocalNetworkAccess) {
        self.local_network = permissions;
    }

    /// Use `store` as the browser-owned cookie store every
    /// renderer's broker mediates through (M3-56).
    pub fn set_cookie_store(&mut self, store: Arc<dyn CookieStore>) {
        self.cookie_store = store;
    }

    /// Set the display scale factor announced to newly
    /// spawned renderers (M3-53); non-finite or
    /// non-positive values fall back to 1.0.
    pub fn set_viewport_scale(&mut self, scale: f32) {
        self.viewport_scale = if scale.is_finite() && scale > 0.0 {
            scale
        } else {
            1.0
        };
    }

    /// Set the grace period before an idle renderer (no attached
    /// tabs) is shut down (M3-60).
    pub fn set_idle_grace_period(&mut self, grace: Duration) {
        self.idle_grace_period = grace;
    }

    /// Set the maximum number of concurrent live renderer
    /// processes (M3-60). Clamped to at least 1.
    pub fn set_max_renderers(&mut self, max: usize) {
        self.max_renderers = max.max(1);
    }

    /// Whether `site` is currently blocked from restarting due to
    /// repeated crashes within the crash-loop window (M3-60).
    #[must_use]
    pub fn is_crash_looped(&self, site: &str) -> bool {
        #[cfg(any(unix, windows))]
        {
            let now = std::time::Instant::now();
            self.state.crash_history.get(site).is_some_and(|times| {
                times
                    .iter()
                    .filter(|t| now.saturating_duration_since(**t) < self.crash_window)
                    .count()
                    >= self.crash_limit
            })
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = site;
            false
        }
    }

    /// The isolation class this host assigns to `url`.
    #[must_use]
    pub fn classification(&self, url: &str) -> IsolationClass {
        classify_url(url, &self.trusted_hosts)
    }

    /// Number of live renderer processes.
    #[must_use]
    pub fn renderer_count(&self) -> usize {
        #[cfg(any(unix, windows))]
        {
            self.state.renderers.len()
        }
        #[cfg(not(any(unix, windows)))]
        {
            0
        }
    }

    /// OS process IDs of all live renderer processes (M3-60).
    #[must_use]
    pub fn renderer_pids(&self) -> Vec<u32> {
        #[cfg(any(unix, windows))]
        {
            self.state
                .renderers
                .values()
                .map(|handle| handle.child.id())
                .collect()
        }
        #[cfg(not(any(unix, windows)))]
        {
            Vec::new()
        }
    }

    /// The browser-recorded navigation target URL for
    /// `tab_id` (M3-54): the page a link click on the
    /// presented page started from, recorded when the
    /// navigation was granted.
    #[must_use]
    pub fn navigation_target(&self, tab_id: TabId) -> Option<Url> {
        #[cfg(any(unix, windows))]
        {
            let site = self.site_for_tab(tab_id)?;
            self.state.renderers.get(site)?.grants.target(tab_id)
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = tab_id;
            None
        }
    }

    /// Record `url` as `tab_id`'s current document in its
    /// renderer's grants (M3-55 round 2, POST adoption).
    pub fn note_document(&self, tab_id: TabId, url: &str) {
        #[cfg(any(unix, windows))]
        {
            let Some(site) = self.site_for_tab(tab_id) else {
                return;
            };
            if let (Some(handle), Ok(url)) =
                (self.state.renderers.get(site), spiral_core::Url::parse(url))
            {
                handle.grants.note_document(tab_id, &url);
            }
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = (tab_id, url);
        }
    }

    /// The origin of the document this tab's navigation
    /// most recently dialled (M3-54 round 2): the site
    /// actually shown after redirects, from broker records.
    #[must_use]
    pub fn navigation_document(&self, tab_id: TabId) -> Option<Url> {
        #[cfg(any(unix, windows))]
        {
            let site = self.site_for_tab(tab_id)?;
            self.state.renderers.get(site)?.grants.document(tab_id)
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = tab_id;
            None
        }
    }

    /// The site whose renderer serves `tab_id`, if any.
    #[must_use]
    pub fn site_for_tab(&self, tab_id: TabId) -> Option<&str> {
        #[cfg(any(unix, windows))]
        {
            self.state.tab_sites.get(&tab_id).map(String::as_str)
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = tab_id;
            None
        }
    }
}

#[cfg(any(unix, windows))]
impl RendererHost {
    /// Ensure a renderer is serving `url` for `tab_id` at the
    /// given viewport, spawning (with `Hello` handshake) or
    /// reusing the per-site process as needed, and navigate it.
    ///
    /// Shared-trusted URLs spawn nothing. URLs without a site key
    /// get a dedicated process keyed by tab, so isolation is never
    /// weakened by an unparseable URL.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Ipc`] when the program cannot be spawned,
    /// the handshake times out or mismatches, or the navigation
    /// cannot be sent. A failed spawn kills the child before
    /// returning.
    pub async fn ensure_renderer(
        &mut self,
        tab_id: TabId,
        url: &str,
        viewport: (f32, f32),
    ) -> Result<EnsureOutcome> {
        self.ensure_renderer_from(tab_id, url, viewport, None).await
    }

    /// [`Self::ensure_renderer`] for a navigation started by the page
    /// at `initiator`, such as a form it submitted (M3-49).
    ///
    /// # Errors
    ///
    /// As [`Self::ensure_renderer`], and when a page tries to open a
    /// shared-trusted URL: no renderer would apply the initiator.
    pub async fn ensure_renderer_from(
        &mut self,
        tab_id: TabId,
        url: &str,
        viewport: (f32, f32),
        initiator: Option<&str>,
    ) -> Result<EnsureOutcome> {
        self.ensure_inner(
            tab_id,
            url,
            viewport,
            initiator,
            InitialNavigation::Navigate { max_redirects: 5 },
        )
        .await
    }

    /// Like [`Self::ensure_renderer_from`] with an explicit cumulative
    /// `max_redirects` budget for the destination renderer (M3-37).
    pub async fn ensure_renderer_with_redirects(
        &mut self,
        tab_id: TabId,
        url: &str,
        viewport: (f32, f32),
        initiator: Option<&str>,
        max_redirects: u8,
    ) -> Result<EnsureOutcome> {
        self.ensure_inner(
            tab_id,
            url,
            viewport,
            initiator,
            InitialNavigation::Navigate { max_redirects },
        )
        .await
    }

    /// Like [`Self::ensure_renderer_from`] but without
    /// sending the initial `Navigate` (M3-55 round 2): for a
    /// form POST, whose fetch the browser drives into the
    /// destination renderer itself. Grants open with the
    /// browser-recorded initiator/target and the tab attaches
    /// to the destination site exactly as a navigation would.
    pub async fn ensure_renderer_for_submit(
        &mut self,
        tab_id: TabId,
        url: &str,
        viewport: (f32, f32),
        initiator: Option<&str>,
    ) -> Result<EnsureOutcome> {
        self.ensure_inner(tab_id, url, viewport, initiator, InitialNavigation::None)
            .await
    }

    async fn ensure_inner(
        &mut self,
        tab_id: TabId,
        url: &str,
        viewport: (f32, f32),
        initiator: Option<&str>,
        initial_nav: InitialNavigation,
    ) -> Result<EnsureOutcome> {
        self.state.last_failure_kind = None;
        if self.classification(url) == IsolationClass::SharedTrusted {
            if initiator.is_some() {
                return Err(Error::Ipc(format!(
                    "a page cannot open the shared-trusted URL {url:?}"
                )));
            }
            return Ok(EnsureOutcome::SharedTrusted { tab_id });
        }
        let site = site_key(url).unwrap_or_else(|| format!("tab:{tab_id}"));
        // Reap any renderer processes that have already exited
        // before deciding whether to reuse or spawn (M3-60).
        let _ = self.prune_dead_renderers().await;
        // The document that asked is on its way out.
        self.local_network.withdraw(tab_id);
        if self.state.renderers.contains_key(&site) {
            let initiator_url = initiator.and_then(|value| Url::parse(value).ok());
            let target_url = Url::parse(url).ok();
            let send_res = {
                let handle = self
                    .state
                    .renderers
                    .get_mut(&site)
                    .expect("checked contains_key");
                handle
                    .grants
                    .open(tab_id, initiator_url.as_ref(), target_url.as_ref());
                // A reused renderer keeps its last viewport:
                // announce the current one first so the new
                // page paints at today's size/scale (M3-53
                // round 1), exactly like the spawn path does.
                let mut res = handle
                    .transport
                    .send(&IPCMessage::BrowserToRenderer(BrowserToRenderer::Resize {
                        tab_id,
                        width: viewport.0,
                        height: viewport.1,
                        scale: self.viewport_scale,
                        respond: false,
                    }))
                    .await;
                if res.is_ok() {
                    if let InitialNavigation::Navigate { max_redirects } = initial_nav {
                        let nav = if max_redirects == 5 {
                            BrowserToRenderer::Navigate {
                                tab_id,
                                url: url.to_string(),
                                initiator: initiator.map(str::to_string),
                            }
                        } else {
                            BrowserToRenderer::NavigateWithRedirects {
                                tab_id,
                                url: url.to_string(),
                                initiator: initiator.map(str::to_string),
                                max_redirects,
                            }
                        };
                        res = handle
                            .transport
                            .send(&IPCMessage::BrowserToRenderer(nav))
                            .await;
                    }
                }
                res
            };
            if let Err(err) = send_res {
                self.remove_dead_renderer(&site, true).await;
                self.state.last_failure_kind = Some(RendererFailureKind::ProcessStopped);
                return Err(err);
            }
            self.attach_tab(tab_id, &site);
            return Ok(EnsureOutcome::Reused { site, tab_id });
        }
        if self.is_crash_looped(&site) {
            self.state.last_failure_kind = Some(RendererFailureKind::CrashLoop);
            return Err(Error::Ipc(format!(
                "renderer crash loop for {site}: refused restart after {} crashes",
                self.crash_limit
            )));
        }
        self.enforce_renderer_cap(tab_id).await?;
        self.spawn_renderer(site, tab_id, url, viewport, initiator, initial_nav)
            .await
    }

    /// `tab_id` is now served by `site`'s renderer; the one it left
    /// may no longer connect for it, and enters its idle grace
    /// period if no other tab remains attached.
    fn attach_tab(&mut self, tab_id: TabId, site: &str) {
        let now = std::time::Instant::now();
        if let Some(handle) = self.state.renderers.get_mut(site) {
            handle.idle_since = None;
        }
        let left = self.state.tab_sites.insert(tab_id, site.to_string());
        if let Some(old_site) = left.filter(|left| left != site) {
            if let Some(handle) = self.state.renderers.get(&old_site) {
                handle.grants.revoke(tab_id);
            }
            // It could still ask while the new renderer spawned.
            self.local_network.withdraw(tab_id);
            if !self.state.tab_sites.values().any(|s| s == &old_site) {
                if let Some(handle) = self.state.renderers.get_mut(&old_site) {
                    handle.idle_since.get_or_insert(now);
                }
            }
        }
    }

    /// Record a crash timestamp for `site`, pruning entries outside
    /// the sliding window.
    fn record_crash(&mut self, site: &str) {
        let now = std::time::Instant::now();
        let entries = self
            .state
            .crash_history
            .entry(site.to_string())
            .or_default();
        entries.retain(|t| now.saturating_duration_since(*t) < self.crash_window);
        entries.push(now);
    }

    /// Remove a dead renderer for `site`, clean up its handle,
    /// detach any tabs that were on it, and optionally record a crash.
    async fn remove_dead_renderer(&mut self, site: &str, crashed: bool) {
        let detached: Vec<TabId> = self
            .state
            .tab_sites
            .iter()
            .filter_map(|(&tab_id, s)| (s == site).then_some(tab_id))
            .collect();
        for &tab_id in &detached {
            self.state.tab_sites.remove(&tab_id);
            self.local_network.withdraw(tab_id);
        }
        if let Some(mut handle) = self.state.renderers.remove(site) {
            for tab_id in detached {
                handle.grants.revoke(tab_id);
            }
            shutdown_handle(&mut handle).await;
            if crashed {
                self.record_crash(site);
                self.state.recently_died.push(site.to_string());
            }
        }
    }

    /// Drain the list of sites whose renderer died since the last
    /// call (regardless of which host operation detected the exit).
    pub fn take_dead_renderers(&mut self) -> Vec<String> {
        std::mem::take(&mut self.state.recently_died)
    }

    /// Take the typed failure classification from the most recent
    /// host operation, if it was a renderer process stop or crash loop.
    pub fn take_last_failure_kind(&mut self) -> Option<RendererFailureKind> {
        self.state.last_failure_kind.take()
    }

    /// Reap any renderer whose child process has already exited.
    /// Returns the list of site keys whose renderer died.
    pub async fn prune_dead_renderers(&mut self) -> Vec<String> {
        let sites: Vec<String> = self.state.renderers.keys().cloned().collect();
        let mut died = Vec::new();
        for site in sites {
            let exited = self
                .state
                .renderers
                .get_mut(&site)
                .is_some_and(|handle| matches!(handle.child.try_wait(), Ok(Some(_))));
            if exited {
                self.remove_dead_renderer(&site, true).await;
                died.push(site);
            }
        }
        died
    }

    /// Shut down idle renderers (no attached tabs) whose grace
    /// period has elapsed. Returns how many were reaped.
    pub async fn reap_idle_renderers(&mut self) -> usize {
        let _ = self.prune_dead_renderers().await;
        let now = std::time::Instant::now();
        let expired: Vec<String> = self
            .state
            .renderers
            .iter()
            .filter_map(|(site, handle)| {
                let since = handle.idle_since?;
                let has_tab = self.state.tab_sites.values().any(|s| s == site);
                (!has_tab && now.saturating_duration_since(since) >= self.idle_grace_period)
                    .then(|| site.clone())
            })
            .collect();
        let count = expired.len();
        for site in expired {
            if let Some(mut handle) = self.state.renderers.remove(&site) {
                shutdown_handle(&mut handle).await;
            }
        }
        count
    }

    /// Ensure spawning a new renderer for `tab_id` will not exceed
    /// `self.max_renderers`: first reap expired idle renderers, then
    /// evict the oldest idle renderer, or `tab_id`'s own previous
    /// sole-owner renderer if it is leaving it.
    async fn enforce_renderer_cap(&mut self, tab_id: TabId) -> Result<()> {
        self.reap_idle_renderers().await;
        while self.state.renderers.len() >= self.max_renderers {
            let oldest_idle = self
                .state
                .renderers
                .iter()
                .filter_map(|(site, handle)| {
                    let since = handle.idle_since?;
                    let has_tab = self.state.tab_sites.values().any(|s| s == site);
                    (!has_tab).then_some((site.clone(), since))
                })
                .min_by_key(|(_, since)| *since)
                .map(|(site, _)| site);
            if let Some(site) = oldest_idle {
                if let Some(mut handle) = self.state.renderers.remove(&site) {
                    shutdown_handle(&mut handle).await;
                }
                continue;
            }
            // If `tab_id` is the sole tab on its current site, it is
            // leaving that site anyway, so evict it to make room.
            if let Some(old_site) = self.state.tab_sites.get(&tab_id).cloned() {
                let other_tabs = self
                    .state
                    .tab_sites
                    .iter()
                    .any(|(&t, s)| t != tab_id && s == &old_site);
                if !other_tabs {
                    self.state.tab_sites.remove(&tab_id);
                    self.local_network.withdraw(tab_id);
                    if let Some(mut handle) = self.state.renderers.remove(&old_site) {
                        handle.grants.revoke(tab_id);
                        shutdown_handle(&mut handle).await;
                    }
                    continue;
                }
            }
            return Err(Error::Ipc(format!(
                "renderer process cap ({}) reached with all renderers active",
                self.max_renderers
            )));
        }
        Ok(())
    }

    /// Spawn the renderer program, accept its connection, and
    /// complete the handshake: first message must be `Hello`
    /// naming this tab at the current protocol version, answered
    /// with `Resize` (the announced viewport) and the initial
    /// `Navigate`.
    async fn spawn_renderer(
        &mut self,
        site: String,
        tab_id: TabId,
        url: &str,
        viewport: (f32, f32),
        initiator: Option<&str>,
        initial_nav: InitialNavigation,
    ) -> Result<EnsureOutcome> {
        self.state.spawn_counter += 1;
        let counter = self.state.spawn_counter;
        #[cfg(unix)]
        let (endpoint, listener, socket_path) = {
            // Short names matter: `sun_path` caps at 104 bytes on
            // macOS, and a deep runtime directory (the long
            // `$TMPDIR` paths CI images use) eats most of it.
            let socket_path = self
                .runtime_dir
                .join(format!("sr-{}-{counter}.sock", std::process::id()));
            let socket_arg = socket_path.to_string_lossy().into_owned();
            if socket_arg.len() >= 104 {
                return Err(Error::Ipc(format!(
                    "renderer socket path {socket_arg:?} is too long for a Unix socket (104-byte limit); use a shorter runtime directory"
                )));
            }
            let listener = UnixListener::bind(&socket_arg)?;
            (socket_arg, PlatformListener::Unix(listener), socket_path)
        };
        // The socket broker endpoint (M3-34): bound now, accepted
        // by the broker task once the renderer's pid is known.
        #[cfg(unix)]
        let (broker_arg, broker_listener, broker_path) = {
            let broker_path = self
                .runtime_dir
                .join(format!("sb-{}-{counter}.sock", std::process::id()));
            let broker_arg = broker_path.to_string_lossy().into_owned();
            if broker_arg.len() >= 104 {
                return Err(Error::Ipc(format!(
                    "renderer broker socket path {broker_arg:?} is too long for a Unix socket (104-byte limit); use a shorter runtime directory"
                )));
            }
            let _ = std::fs::remove_file(&broker_path);
            let listener = tokio::net::UnixListener::bind(&broker_path)
                .map_err(|e| Error::Ipc(format!("broker socket bind {broker_arg:?}: {e}")))?;
            (broker_arg, BrokerListener::Unix(listener), broker_path)
        };
        #[cfg(windows)]
        let (endpoint, listener) = {
            // No filesystem endpoint on Windows: the pipe instance
            // is created by `bind`, before the child spawns, so
            // winlaunch can grant the AppContainer on its handle;
            // `accept` (in finish_spawn) only waits for the client.
            let pipe_seq = PIPE_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let pipe_name = format!(
                r"\\.\pipe\spiral-renderer-{}-{pipe_seq}",
                std::process::id()
            );
            let _ = counter;
            let listener = PipeListener::bind(&pipe_name)?;
            (pipe_name, PlatformListener::Pipe(listener))
        };
        // The socket broker pipe (M3-34): the first and only
        // instance, created now so winlaunch can grant the
        // AppContainer SID on its handle (WRITE_DAC) before the
        // renderer runs.
        #[cfg(windows)]
        let (broker_arg, broker_listener, broker_pipe_handle) = {
            use std::os::windows::io::AsRawHandle;
            let pipe_seq = PIPE_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let name = format!(r"\\.\pipe\spiral-broker-{}-{pipe_seq}", std::process::id());
            let server = tokio::net::windows::named_pipe::ServerOptions::new()
                .first_pipe_instance(true)
                .write_dac(true)
                .create(&name)
                .map_err(|e| Error::Ipc(format!("broker pipe {name:?}: {e}")))?;
            let handle = server.as_raw_handle() as usize as u64;
            (name, BrokerListener::Pipe(server), handle)
        };
        // The page storage channel (M3-10): one listener per
        // renderer, mirroring the broker shape.
        #[cfg(unix)]
        let (storage_arg, storage_listener, storage_path) = {
            let storage_path = self
                .runtime_dir
                .join(format!("ss-{}-{counter}.sock", std::process::id()));
            let storage_arg = storage_path.to_string_lossy().into_owned();
            if storage_arg.len() >= 104 {
                return Err(Error::Ipc(format!(
                    "renderer storage socket path {storage_arg:?} is too long for a Unix socket (104-byte limit); use a shorter runtime directory"
                )));
            }
            let _ = std::fs::remove_file(&storage_path);
            let listener = tokio::net::UnixListener::bind(&storage_path)
                .map_err(|e| Error::Ipc(format!("storage socket bind {storage_arg:?}: {e}")))?;
            (storage_arg, StorageListener::Unix(listener), storage_path)
        };
        #[cfg(windows)]
        let (storage_arg, storage_listener, storage_pipe_handle) = {
            use std::os::windows::io::AsRawHandle;
            let pipe_seq = PIPE_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let name = format!(r"\\.\pipe\spiral-storage-{}-{pipe_seq}", std::process::id());
            let server = tokio::net::windows::named_pipe::ServerOptions::new()
                .first_pipe_instance(true)
                .write_dac(true)
                .create(&name)
                .map_err(|e| Error::Ipc(format!("storage pipe {name:?}: {e}")))?;
            let handle = server.as_raw_handle() as usize as u64;
            (name, StorageListener::Pipe(server), handle)
        };
        // Confined spawn (M3-08, ADR 0037): the renderer runs
        // under the platform applicator's profile with a
        // per-renderer scratch root. `spawn_confined` is
        // synchronous (and on Windows waits for the helper's
        // ready signal), so it runs on a blocking thread; the
        // stdio is inherited, as it is for every
        // `spawn_confined` caller (the renderer is silent on
        // stdout in normal operation).
        // Under the per-host runtime directory on every platform:
        // the counter restarts per host, so a process-wide name
        // (as Windows used before M3-34) let one host's teardown
        // delete another's live scratch directory — measured as
        // `CreateProcessAsUserW: The directory name is invalid`
        // when shells spawned in parallel on `test-windows`.
        let scratch_dir = self.runtime_dir.join(format!("renderer-scratch-{counter}"));
        std::fs::create_dir_all(&scratch_dir).map_err(|e| {
            Error::Ipc(format!(
                "failed to create renderer scratch directory {}: {e}",
                scratch_dir.display()
            ))
        })?;
        let mut cleanup = SpawnCleanup {
            cancelled: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            child: None,
            broker: None,
            storage: None,
            scratch_dir: scratch_dir.clone(),
            #[cfg(unix)]
            socket_path: socket_path.clone(),
            #[cfg(unix)]
            broker_path: broker_path.clone(),
            #[cfg(unix)]
            storage_path: storage_path.clone(),
            armed: true,
        };
        #[cfg(unix)]
        let ipc_sockets = vec![
            socket_path.clone(),
            broker_path.clone(),
            storage_path.clone(),
        ];
        #[cfg(windows)]
        let ipc_sockets = vec![
            PathBuf::from(&endpoint),
            PathBuf::from(&broker_arg),
            PathBuf::from(&storage_arg),
        ];
        #[cfg(windows)]
        let ipc_pipe_handles: Vec<u64> = listener
            .instance_handle()
            .await
            .into_iter()
            .chain(std::iter::once(broker_pipe_handle))
            .chain(std::iter::once(storage_pipe_handle))
            .collect();
        #[cfg(not(windows))]
        let ipc_pipe_handles: Vec<u64> = Vec::new();
        let profile = renderer_confinement_profile(
            &scratch_dir,
            &self.program,
            &ipc_sockets,
            &ipc_pipe_handles,
            self.profile_dir.as_deref(),
        )?;
        let token = new_token()?;
        let storage_token = new_token()?;
        let direct = {
            let mut resolver = spiral_net::DnsResolver::new();
            resolver
                .init()
                .map_err(|e| Error::Ipc(format!("broker dns resolver init failed: {e}")))?;
            spiral_network::DirectConnector::new(resolver)
                .with_egress_policy(self.broker_egress.clone())
        };
        let program_string = profile
            .program
            .clone()
            .expect("renderer profile names its program")
            .to_string_lossy()
            .into_owned();
        let mut args: Vec<String> = vec![
            "--socket".to_string(),
            endpoint.clone(),
            "--tab".to_string(),
            tab_id.0.to_string(),
            "--width".to_string(),
            viewport.0.to_string(),
            "--height".to_string(),
            viewport.1.to_string(),
            "--scale".to_string(),
            self.viewport_scale.to_string(),
            "--broker".to_string(),
            broker_arg.clone(),
            "--broker-token".to_string(),
            token.clone(),
            "--storage".to_string(),
            storage_arg.clone(),
            "--storage-token".to_string(),
            storage_token.clone(),
        ];
        if let Some(dir) = &self.profile_dir {
            args.push("--profile-dir".to_string());
            args.push(dir.to_string_lossy().into_owned());
        }
        let cancel_clone = Arc::clone(&cleanup.cancelled);
        let scratch_clone = scratch_dir.clone();
        #[cfg(unix)]
        let socket_clone = socket_path.clone();
        #[cfg(unix)]
        let broker_clone = broker_path.clone();
        #[cfg(unix)]
        let storage_clone = storage_path.clone();
        let confined = tokio::task::spawn_blocking(move || {
            let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
            let res = spawn_confined_child(&profile, &program_string, &arg_refs);
            if cancel_clone.load(std::sync::atomic::Ordering::Acquire) {
                if let Ok(mut confined) = res {
                    kill_child(&mut confined.child);
                    let _ = confined.child.wait();
                }
                let _ = std::fs::remove_dir_all(&scratch_clone);
                #[cfg(unix)]
                {
                    let _ = std::fs::remove_file(&socket_clone);
                    let _ = std::fs::remove_file(&broker_clone);
                    let _ = std::fs::remove_file(&storage_clone);
                }
                return Err(Error::Ipc("renderer spawn cancelled".to_string()));
            }
            res
        })
        .await
        .map_err(|e| Error::Ipc(format!("renderer spawn task failed: {e}")))?
        .map_err(|e| match e {
            Error::Sandbox(message) => Error::Ipc(format!(
                "confined spawn of renderer {} refused: {message}",
                self.program.display()
            )),
            other => other,
        })?;
        let pid = confined.pid;
        cleanup.child = Some(confined.child);
        let grants = NavigationGrants::default();
        let broker = {
            let policy = BrokerPolicy {
                grants: grants.clone(),
                initiator: Initiator::new(&site),
                local_network: self.local_network.clone(),
                cookies: self.cookie_store.clone(),
                site: spiral_network::Origin::parse(&site),
            };
            tokio::spawn(async move {
                let channel =
                    match tokio::time::timeout(BROKER_ACCEPT_TIMEOUT, broker_listener.accept(pid))
                        .await
                    {
                        Ok(Ok(channel)) => channel,
                        Ok(Err(err)) => {
                            warn!("renderer broker accept failed: {err}");
                            return;
                        }
                        Err(_) => {
                            warn!(
                            "renderer did not connect its broker within {BROKER_ACCEPT_TIMEOUT:?}"
                        );
                            return;
                        }
                    };
                if let Err(err) = serve_broker(channel, &token, policy, direct).await {
                    warn!("renderer broker closed: {err}");
                }
            })
        };
        cleanup.broker = Some(broker);
        let storage = {
            let storage_grants = grants.clone();
            let storage_engine = Arc::clone(&self.storage);
            let storage_token_clone = storage_token.clone();
            tokio::spawn(async move {
                serve_storage_listener(
                    storage_listener,
                    storage_token_clone,
                    storage_grants,
                    storage_engine,
                )
                .await;
            })
        };
        cleanup.storage = Some(storage);
        // The initial navigation is in flight from here.
        let initiator_url = initiator.and_then(|value| Url::parse(value).ok());
        let target_url = Url::parse(url).ok();
        grants.open(tab_id, initiator_url.as_ref(), target_url.as_ref());

        let transport = match self
            .finish_spawn(
                &listener,
                cleanup.child.as_mut().expect("child set"),
                tab_id,
                url,
                initiator,
                initial_nav,
            )
            .await
        {
            Ok(transport) => transport,
            Err(err) => {
                cleanup.finish_with_error();
                self.record_crash(&site);
                return Err(err);
            }
        };
        let (child, broker, storage) = cleanup.disarm();
        self.state.recently_died.retain(|s| s != &site);
        self.attach_tab(tab_id, &site);
        self.state.renderers.insert(
            site.clone(),
            RendererHandle {
                #[cfg(unix)]
                socket_path,
                scratch_dir,
                _endpoint: endpoint,
                child,
                transport,
                queued: VecDeque::new(),
                grants,
                broker,
                storage,
                #[cfg(unix)]
                broker_path,
                #[cfg(unix)]
                storage_path,
                idle_since: None,
            },
        );
        Ok(EnsureOutcome::Spawned { site, tab_id })
    }

    /// Drive the post-spawn exchanges on the accepted transport:
    /// validate `Hello`, then send `Resize` and `Navigate`.
    /// Returns the transport ready for the handle on success;
    /// kills `child` before returning any error.
    async fn finish_spawn(
        &self,
        listener: &PlatformListener,
        child: &mut std::process::Child,
        tab_id: TabId,
        url: &str,
        initiator: Option<&str>,
        initial_nav: InitialNavigation,
    ) -> Result<Box<dyn IpcTransport>> {
        let (mut transport, (width, height)) =
            self.accept_and_hello(listener, child, tab_id).await?;
        if let Err(err) = transport
            .send(&IPCMessage::BrowserToRenderer(BrowserToRenderer::Resize {
                tab_id,
                width,
                height,
                scale: self.viewport_scale,
                respond: false,
            }))
            .await
        {
            kill_child(child);
            return Err(err);
        }
        if let InitialNavigation::Navigate { max_redirects } = initial_nav {
            let nav = if max_redirects == 5 {
                BrowserToRenderer::Navigate {
                    tab_id,
                    url: url.to_string(),
                    initiator: initiator.map(str::to_string),
                }
            } else {
                BrowserToRenderer::NavigateWithRedirects {
                    tab_id,
                    url: url.to_string(),
                    initiator: initiator.map(str::to_string),
                    max_redirects,
                }
            };
            if let Err(err) = transport.send(&IPCMessage::BrowserToRenderer(nav)).await {
                kill_child(child);
                return Err(err);
            }
        }
        Ok(transport)
    }

    /// Accept the renderer connection and validate its `Hello`
    /// (matching tab, current protocol version), returning the
    /// transport and its announced viewport. Kills `child` on
    /// any failure.
    async fn accept_and_hello(
        &self,
        listener: &PlatformListener,
        child: &mut std::process::Child,
        tab_id: TabId,
    ) -> Result<(Box<dyn IpcTransport>, (f32, f32))> {
        let mut transport = match tokio::time::timeout(HANDSHAKE_TIMEOUT, listener.accept()).await {
            Ok(Ok(transport)) => transport,
            Ok(Err(err)) => {
                kill_child(child);
                return Err(err);
            }
            Err(_) => {
                kill_child(child);
                return Err(Error::Ipc(format!(
                    "renderer for tab {tab_id} did not connect within {HANDSHAKE_TIMEOUT:?}"
                )));
            }
        };
        let first = match tokio::time::timeout(HANDSHAKE_TIMEOUT, transport.recv()).await {
            Ok(Ok(msg)) => msg,
            Ok(Err(err)) => {
                kill_child(child);
                return Err(err);
            }
            Err(_) => {
                kill_child(child);
                return Err(Error::Ipc(format!(
                    "renderer for tab {tab_id} sent no Hello within {HANDSHAKE_TIMEOUT:?}"
                )));
            }
        };
        match &first {
            IPCMessage::Hello(hello)
                if hello.tab_id == tab_id
                    && hello.protocol_version == HelloMessage::PROTOCOL_VERSION =>
            {
                Ok((transport, (hello.viewport_width, hello.viewport_height)))
            }
            IPCMessage::Hello(hello) => {
                kill_child(child);
                Err(Error::Ipc(format!(
                    "renderer handshake mismatch for tab {tab_id}: \
                     expected Hello(tab={tab_id}, protocol={}), got \
                     Hello(tab={}, protocol={})",
                    HelloMessage::PROTOCOL_VERSION,
                    hello.tab_id,
                    hello.protocol_version
                )))
            }
            other => {
                let description = format!("{other:?}");
                kill_child(child);
                Err(Error::Ipc(format!(
                    "renderer for tab {tab_id} sent {description} before Hello"
                )))
            }
        }
    }

    /// Receive the next message from the renderer serving `site`.
    ///
    /// A tab's navigation grant completes here, and only here:
    /// on `NavigateComplete` (full settle, ADR 0050) or on a
    /// cross-site `NavigationRedirect` — never on an early or
    /// settled `Frame`, so image loads after first paint keep
    /// riding the grant that first paint preceded.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Ipc`] for an unknown site or a closed
    /// channel.
    pub async fn next_message(&mut self, site: &str) -> Result<IPCMessage> {
        self.state.last_failure_kind = None;
        let recv_res = {
            let handle = self
                .state
                .renderers
                .get_mut(site)
                .ok_or_else(|| Error::Ipc(format!("no renderer for site {site:?}")))?;
            handle.transport.recv().await
        };
        match recv_res {
            Ok(msg) => {
                if let IPCMessage::RendererToBrowser(
                    RendererToBrowser::NavigateComplete { tab_id, .. }
                    | RendererToBrowser::NavigationRedirect { tab_id, .. },
                ) = &msg
                {
                    if let Some(handle) = self.state.renderers.get(site) {
                        handle.grants.complete(*tab_id);
                    }
                }
                Ok(msg)
            }
            Err(err) => {
                self.remove_dead_renderer(site, true).await;
                self.state.last_failure_kind = Some(RendererFailureKind::ProcessStopped);
                Err(err)
            }
        }
    }

    /// Queue `msg` for the renderer serving `tab_id` without
    /// touching the transport yet.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Ipc`] when the tab has no renderer or the
    /// bounded queue is full (backpressure: the caller must flush
    /// or drop work, never grow the queue without bound).
    pub fn queue_message(&mut self, tab_id: TabId, msg: IPCMessage) -> Result<()> {
        let site = self
            .state
            .tab_sites
            .get(&tab_id)
            .ok_or_else(|| Error::Ipc(format!("no renderer for tab {tab_id}")))?
            .clone();
        let handle = self
            .state
            .renderers
            .get_mut(&site)
            .ok_or_else(|| Error::Ipc(format!("no renderer for site {site:?}")))?;
        if handle.queued.len() >= OUTBOUND_CAPACITY {
            return Err(Error::Ipc(format!(
                "renderer outbound queue full for tab {tab_id} (capacity {OUTBOUND_CAPACITY})"
            )));
        }
        handle.queued.push_back(msg);
        Ok(())
    }

    /// Drain the queued messages for `tab_id`'s renderer to its
    /// transport, returning how many were sent. A failed send
    /// returns the unsent message to the front of the queue.
    pub async fn flush(&mut self, tab_id: TabId) -> Result<usize> {
        self.state.last_failure_kind = None;
        let site = self
            .state
            .tab_sites
            .get(&tab_id)
            .ok_or_else(|| Error::Ipc(format!("no renderer for tab {tab_id}")))?
            .clone();
        let handle = self
            .state
            .renderers
            .get_mut(&site)
            .ok_or_else(|| Error::Ipc(format!("no renderer for site {site:?}")))?;
        let mut sent = 0usize;
        while let Some(msg) = handle.queued.pop_front() {
            // Queued navigations open a grant carrying their
            // initiator (reloads record none: the browser
            // sent no initiator for them, matching the typed
            // case in the renderer).
            let queued_nav = match &msg {
                IPCMessage::BrowserToRenderer(
                    BrowserToRenderer::Navigate {
                        tab_id,
                        initiator,
                        url,
                    }
                    | BrowserToRenderer::NavigateWithRedirects {
                        tab_id,
                        initiator,
                        url,
                        ..
                    },
                ) => Some((
                    *tab_id,
                    initiator
                        .as_deref()
                        .and_then(|value| Url::parse(value).ok()),
                    Url::parse(url).ok(),
                )),
                IPCMessage::BrowserToRenderer(BrowserToRenderer::Reload { tab_id }) => {
                    // Keep the recorded initiator and target: a
                    // reload re-runs the navigation that started
                    // the current page (M3-49/M3-56).
                    Some((
                        *tab_id,
                        handle.grants.initiator(*tab_id),
                        handle.grants.target(*tab_id),
                    ))
                }
                _ => None,
            };
            if let Some((tab_id, initiator, target)) = queued_nav {
                handle
                    .grants
                    .open(tab_id, initiator.as_ref(), target.as_ref());
            }
            match handle.transport.send(&msg).await {
                Ok(()) => sent += 1,
                Err(err) => {
                    handle.queued.push_front(msg);
                    self.remove_dead_renderer(&site, true).await;
                    self.state.last_failure_kind = Some(RendererFailureKind::ProcessStopped);
                    return Err(err);
                }
            }
        }
        Ok(sent)
    }

    /// `tab_id` now shows a page the shell draws itself. Its last
    /// document's renderer stays for the idle grace period, but may
    /// not connect or ask for permission until the tab navigates
    /// there again.
    pub fn leave_page(&mut self, tab_id: TabId) {
        if let Some(site) = self.state.tab_sites.remove(&tab_id) {
            if let Some(handle) = self.state.renderers.get(&site) {
                handle.grants.revoke(tab_id);
            }
            self.local_network.withdraw(tab_id);
            if !self.state.tab_sites.values().any(|s| s == &site) {
                if let Some(handle) = self.state.renderers.get_mut(&site) {
                    handle
                        .idle_since
                        .get_or_insert_with(std::time::Instant::now);
                }
            }
        } else {
            self.local_network.withdraw(tab_id);
        }
    }

    /// Stop an unresponsive navigation/page on `tab_id` immediately:
    /// detach the tab and kill its renderer if no other tab uses it,
    /// without recording a crash (explicit user stop).
    pub async fn stop_tab(&mut self, tab_id: TabId) -> Result<bool> {
        self.close_tab(tab_id).await
    }

    /// Detach `tab_id` from its renderer. The process is killed
    /// only when the tab was the site's last; other tabs on the
    /// same site keep their renderer.
    pub async fn close_tab(&mut self, tab_id: TabId) -> Result<bool> {
        let Some(site) = self.state.tab_sites.remove(&tab_id) else {
            return Ok(false);
        };
        self.local_network.withdraw(tab_id);
        if let Some(handle) = self.state.renderers.get(&site) {
            handle.grants.revoke(tab_id);
            handle.grants.clear_dials(tab_id);
        }
        if self.state.tab_sites.values().any(|s| s == &site) {
            return Ok(true);
        }
        if let Some(mut handle) = self.state.renderers.remove(&site) {
            shutdown_handle(&mut handle).await;
        }
        Ok(true)
    }

    /// Kill and reap every renderer process.
    pub async fn shutdown(&mut self) {
        let sites: Vec<String> = self.state.renderers.keys().cloned().collect();
        for site in sites {
            if let Some(mut handle) = self.state.renderers.remove(&site) {
                shutdown_handle(&mut handle).await;
            }
        }
        self.state.tab_sites.clear();
    }
}

/// Drop guard for an in-flight renderer spawn so cancelling
/// the future never orphans the child process, broker task, or
/// runtime files (M3-60).
#[cfg(any(unix, windows))]
struct SpawnCleanup {
    cancelled: Arc<std::sync::atomic::AtomicBool>,
    child: Option<std::process::Child>,
    broker: Option<tokio::task::JoinHandle<()>>,
    storage: Option<tokio::task::JoinHandle<()>>,
    scratch_dir: PathBuf,
    #[cfg(unix)]
    socket_path: PathBuf,
    #[cfg(unix)]
    broker_path: PathBuf,
    #[cfg(unix)]
    storage_path: PathBuf,
    armed: bool,
}

#[cfg(any(unix, windows))]
impl SpawnCleanup {
    fn disarm(
        mut self,
    ) -> (
        std::process::Child,
        tokio::task::JoinHandle<()>,
        tokio::task::JoinHandle<()>,
    ) {
        self.armed = false;
        let child = self.child.take().expect("child set before disarm");
        let broker = self.broker.take().expect("broker set before disarm");
        let storage = self.storage.take().expect("storage set before disarm");
        (child, broker, storage)
    }

    /// Clean up child, broker, storage, and sockets on a normal
    /// handshake error while preserving `scratch_dir` for
    /// diagnostic/test inspection (e.g. `renderer_host_confined`).
    fn finish_with_error(mut self) {
        self.armed = false;
        if let Some(broker) = self.broker.take() {
            broker.abort();
        }
        if let Some(storage) = self.storage.take() {
            storage.abort();
        }
        if let Some(mut child) = self.child.take() {
            kill_child(&mut child);
            let _ = child.wait();
        }
        #[cfg(unix)]
        {
            let _ = std::fs::remove_file(&self.socket_path);
            let _ = std::fs::remove_file(&self.broker_path);
            let _ = std::fs::remove_file(&self.storage_path);
        }
    }
}

#[cfg(any(unix, windows))]
impl Drop for SpawnCleanup {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        self.cancelled
            .store(true, std::sync::atomic::Ordering::Release);
        if let Some(broker) = self.broker.take() {
            broker.abort();
        }
        if let Some(storage) = self.storage.take() {
            storage.abort();
        }
        if let Some(mut child) = self.child.take() {
            kill_child(&mut child);
            let _ = child.wait();
        }
        let _ = std::fs::remove_dir_all(&self.scratch_dir);
        #[cfg(unix)]
        {
            let _ = std::fs::remove_file(&self.socket_path);
            let _ = std::fs::remove_file(&self.broker_path);
            let _ = std::fs::remove_file(&self.storage_path);
        }
    }
}

/// Kill a spawned child, logging (never hiding) a kill failure.
#[cfg(any(unix, windows))]
fn kill_child(child: &mut std::process::Child) {
    if let Err(err) = child.kill() {
        warn!("failed to kill renderer child {child:?}: {err}");
    }
}

fn load_storage_snapshot(path: &Path, engine: &mut StorageEngine) {
    if !path.is_file() {
        return;
    }
    match std::fs::read(path) {
        Ok(bytes) => {
            if let Err(err) = engine.restore_snapshot(&bytes) {
                log::warn!("discarding unreadable storage snapshot {path:?}: {err}");
            }
        }
        Err(err) => log::warn!("storage snapshot read failed {path:?}: {err}"),
    }
}

/// Build the confinement profile for one spawned renderer
/// (M3-08, ADR 0037): the deny-default renderer preset rooted
/// at the per-renderer scratch directory, with the IPC and socket
/// broker endpoint exceptions, and the profile directory
/// read/write when the host carries one (the renderer's HSTS
/// store lives there, M3-22).
///
/// Network is **denied** on every platform (M3-34, ADR 0039):
/// the renderer neither resolves nor dials — every connection is
/// made by the browser's socket broker and handed over already
/// connected, which no platform's network deny affects (macOS
/// Seatbelt `(deny network*)` with the two unix-socket
/// exceptions; Linux Landlock TCP connect/bind plus seccomp
/// refusing `socket(AF_INET|AF_INET6)`; Windows AppContainer
/// with no network capability). So the profile also denies the
/// renderer any network path of its own, alongside writes and
/// reads outside its roots and exec of any other program.
#[cfg(any(unix, windows))]
fn renderer_confinement_profile(
    scratch_dir: &Path,
    program: &Path,
    ipc_sockets: &[PathBuf],
    ipc_pipe_handles: &[u64],
    profile_dir: Option<&Path>,
) -> Result<ConfinementProfile> {
    let program = if program.is_absolute() {
        program.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|e| {
                Error::Ipc(format!(
                    "cannot absolutize relative renderer program {}: {e}",
                    program.display()
                ))
            })?
            .join(program)
    };
    let mut profile =
        ConfinementProfile::renderer(scratch_dir, &program).with_network(NetworkAccess::Deny);
    for socket in ipc_sockets {
        profile = profile.with_ipc_socket(socket);
    }
    for &handle in ipc_pipe_handles {
        profile = profile.with_ipc_pipe_handle(handle);
    }
    if let Some(dir) = profile_dir {
        std::fs::create_dir_all(dir).map_err(|e| {
            Error::Ipc(format!(
                "failed to create renderer profile directory {}: {e}",
                dir.display()
            ))
        })?;
        profile = profile.with_readable_dir(dir).with_writable_dir(dir);
    }
    Ok(profile)
}

/// Close the transport (which ends the renderer's recv loop),
/// kill and reap the child, and remove the socket file (Unix;
/// Windows named pipes have no file to remove). Close failures
/// are logged; the child is killed and reaped either way, so no
/// process outlives the handle that owned it.
#[cfg(any(unix, windows))]
async fn shutdown_handle(handle: &mut RendererHandle) {
    handle.broker.abort();
    handle.storage.abort();
    if let Err(err) = handle.transport.close().await {
        warn!("renderer transport close failed: {err}");
    }
    kill_child(&mut handle.child);
    if let Err(err) = handle.child.wait() {
        warn!("renderer child reap failed: {err}");
    }
    if let Err(err) = std::fs::remove_dir_all(&handle.scratch_dir) {
        warn!(
            "renderer scratch cleanup failed for {}: {err}",
            handle.scratch_dir.display()
        );
    }
    #[cfg(unix)]
    if let Err(err) = std::fs::remove_file(&handle.socket_path) {
        warn!(
            "renderer socket cleanup failed for {}: {err}",
            handle.socket_path.display()
        );
    }
    #[cfg(unix)]
    if let Err(err) = std::fs::remove_file(&handle.broker_path) {
        warn!(
            "renderer broker socket cleanup failed for {}: {err}",
            handle.broker_path.display()
        );
    }
    #[cfg(unix)]
    if let Err(err) = std::fs::remove_file(&handle.storage_path) {
        warn!(
            "renderer storage socket cleanup failed for {}: {err}",
            handle.storage_path.display()
        );
    }
    #[cfg(windows)]
    let _ = &handle._endpoint;
}

#[cfg(not(any(unix, windows)))]
impl RendererHost {
    /// Renderer process spawn exists only on Unix and Windows in
    /// this delivery; see the module docs. Fails closed and
    /// spawns nothing.
    pub async fn ensure_renderer(
        &mut self,
        _tab_id: TabId,
        _url: &str,
        _viewport: (f32, f32),
    ) -> Result<EnsureOutcome> {
        self.ensure_renderer_from(_tab_id, _url, _viewport, None)
            .await
    }

    /// As [`Self::ensure_renderer`]: refuses, spawns nothing.
    pub async fn ensure_renderer_from(
        &mut self,
        _tab_id: TabId,
        _url: &str,
        _viewport: (f32, f32),
        _initiator: Option<&str>,
    ) -> Result<EnsureOutcome> {
        Err(Error::Ipc(format!(
            "renderer processes are not supported on {} yet; refusing to render untrusted content in-process",
            std::env::consts::OS
        )))
    }

    /// Off Unix/Windows there is never a renderer to queue for.
    pub fn queue_message(&mut self, tab_id: TabId, _msg: IPCMessage) -> Result<()> {
        Err(Error::Ipc(format!(
            "no renderer for tab {tab_id} (unsupported platform)"
        )))
    }

    /// Off Unix/Windows there is never a renderer to flush to.
    pub async fn flush(&mut self, tab_id: TabId) -> Result<usize> {
        let _ = tab_id;
        Err(Error::Ipc(
            "no renderer to flush to (unsupported platform)".to_string(),
        ))
    }

    /// Off Unix/Windows there is never a renderer to read from.
    pub async fn next_message(&mut self, site: &str) -> Result<IPCMessage> {
        Err(Error::Ipc(format!(
            "no renderer for site {site:?} (unsupported platform)"
        )))
    }

    /// Off Unix/Windows there is no renderer to cut off.
    pub fn leave_page(&mut self, _tab_id: TabId) {}

    /// Off Unix/Windows no tab is ever attached.
    pub async fn stop_tab(&mut self, _tab_id: TabId) -> Result<bool> {
        Ok(false)
    }

    /// Off Unix/Windows there are no renderers to prune.
    pub async fn prune_dead_renderers(&mut self) -> Vec<String> {
        Vec::new()
    }

    /// Off Unix/Windows no renderers die.
    pub fn take_dead_renderers(&mut self) -> Vec<String> {
        Vec::new()
    }

    /// Off Unix/Windows there are no renderer failure kinds.
    pub fn take_last_failure_kind(&mut self) -> Option<RendererFailureKind> {
        None
    }

    /// Off Unix/Windows there are no idle renderers to reap.
    pub async fn reap_idle_renderers(&mut self) -> usize {
        0
    }

    /// Off Unix/Windows no tab is ever attached.
    pub async fn close_tab(&mut self, _tab_id: TabId) -> Result<bool> {
        Ok(false)
    }

    /// Off Unix/Windows there is nothing to shut down.
    pub async fn shutdown(&mut self) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_trusted_about_and_web() {
        let trusted = vec!["trusted.example".to_string()];
        assert_eq!(
            classify_url("https://example.com/page", &trusted),
            IsolationClass::PerSiteProcess
        );
        assert_eq!(
            classify_url("https://trusted.example/workspace", &trusted),
            IsolationClass::SharedTrusted
        );
        assert_eq!(
            classify_url("https://TRUSTED.example/", &trusted),
            IsolationClass::SharedTrusted
        );
        assert_eq!(
            classify_url("about:blank", &trusted),
            IsolationClass::SharedTrusted
        );
        assert_eq!(
            classify_url("spiral-fixture://alpha/", &trusted),
            IsolationClass::SharedTrusted
        );
        assert_eq!(
            classify_url("not a url at all", &trusted),
            IsolationClass::PerSiteProcess
        );
        // A subdomain of a trusted host is not the trusted host.
        assert_eq!(
            classify_url("https://sub.trusted.example/", &trusted),
            IsolationClass::PerSiteProcess
        );
    }

    #[test]
    fn site_key_uses_scheme_host_and_effective_port() {
        assert_eq!(
            site_key("https://example.com/a"),
            Some("https://example.com:443".to_string())
        );
        assert_eq!(
            site_key("https://example.com:8443/a"),
            Some("https://example.com:8443".to_string())
        );
        assert_eq!(
            site_key("http://example.com/a"),
            Some("http://example.com:80".to_string())
        );
        assert_eq!(site_key("about:blank"), None);
        assert_eq!(site_key(":::"), None);
    }

    #[test]
    fn same_site_keys_match_across_paths() {
        assert_eq!(
            site_key("https://example.com/a?x=1"),
            site_key("https://example.com/b#frag")
        );
        assert_ne!(
            site_key("https://example.com/"),
            site_key("http://example.com/")
        );
    }

    #[test]
    fn redirect_initiator_fails_closed_on_mismatched_site() {
        assert_eq!(
            redirect_initiator("http://a.example:80", "http://a.example/hop"),
            "http://a.example/hop"
        );
        assert_eq!(
            redirect_initiator("http://a.example:80", "https://b.example/forged"),
            CROSS_SITE_INITIATOR
        );
        assert_eq!(
            redirect_initiator("http://a.example:80", "not-a-url"),
            CROSS_SITE_INITIATOR
        );
    }

    #[test]
    fn next_chain_initiator_prevents_laundering_across_swaps() {
        // Typed navigation (None) records the first cross-origin hop.
        assert_eq!(
            next_chain_initiator("http://a.example:80", "http://a.example/hop", None),
            "http://a.example/hop"
        );
        // Attacker link -> www.victim -> victim: www.victim is cross-site
        // to attacker, so it fails closed rather than laundering www.victim.
        assert_eq!(
            next_chain_initiator(
                "http://www.victim.example:80",
                "http://www.victim.example/bounce",
                Some("http://attacker.example/page"),
            ),
            CROSS_SITE_INITIATOR
        );
        // Victim -> attacker -> victim (A -> B -> A) also fails closed.
        assert_eq!(
            next_chain_initiator(
                "http://attacker.example:80",
                "http://attacker.example/bounce",
                Some("http://victim.example/start"),
            ),
            CROSS_SITE_INITIATOR
        );
        // Same-site origin swap (e.g. different port/subdomain) preserves
        // the original initiator.
        assert_eq!(
            next_chain_initiator(
                "http://sub.victim.example:80",
                "http://sub.victim.example/hop",
                Some("http://victim.example/start"),
            ),
            "http://victim.example/start"
        );
    }
}
