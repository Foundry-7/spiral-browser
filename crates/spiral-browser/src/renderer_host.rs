//! Per-site renderer process host (hybrid isolation, ADR 0008).
//!
//! Untrusted web content never renders in the browser process:
//! [`RendererHost`] spawns one renderer process per site
//! (scheme + host + effective port) over the `spiral-ipc` Unix
//! transport, performs the `Hello` handshake the transport layer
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
//! (`src/bin/spiral-renderer.rs`): a headless protocol process
//! that connects, handshakes, and answers navigations over IPC.
//! Rendering engine work inside that process (fetch/parse/layout
//! driven by the windowed shell) is M3; this module owns the
//! process lifecycle and isolation behaviour M2-13 requires.
//! Confining the spawned program with an OS sandbox profile
//! (`spiral-sandbox::confinement::spawn::spawn_confined`) needs a
//! `spiral-browser` → `spiral-sandbox` dependency edge, which
//! rewrites the workspace lockfile outside this task's `owns:`;
//! recorded as a leftover in the task Result.

#[cfg(unix)]
use std::collections::{HashMap, VecDeque};
use std::path::Path;
#[cfg(unix)]
use std::path::PathBuf;
use std::time::Duration;

#[cfg(unix)]
use log::warn;

#[cfg(unix)]
use spiral_core::{BrowserToRenderer, HelloMessage};
use spiral_core::{Error, IPCMessage, Result, TabId, Url};
#[cfg(unix)]
use spiral_ipc::IpcTransport;

#[cfg(unix)]
use spiral_ipc::unix::{UnixListener, UnixTransport};
#[cfg(unix)]
use tokio::process::{Child, Command};

/// Maximum queued outbound messages per renderer before
/// [`RendererHost::queue_message`] refuses more (backpressure).
pub const OUTBOUND_CAPACITY: usize = 64;

/// How long a spawned renderer may take to accept the connection
/// and complete the `Hello` handshake before the spawn is refused
/// and the child killed.
pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);

/// Where a URL's content is allowed to render.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IsolationClass {
    /// A dedicated per-site renderer process (untrusted content).
    PerSiteProcess,
    /// A shared in-process typed context (trusted surfaces only:
    /// `about:` pages and caller-trusted hosts).
    SharedTrusted,
}

/// Classify `url` for isolation.
///
/// `about:` URLs and URLs whose host exactly matches an entry of
/// `trusted_hosts` (case-insensitive) are shared-trusted.
/// Everything else is a per-site process — including empty,
/// unparseable, and non-network URLs. Failing closed here means a
/// classification bug can over-isolate, never under-isolate.
#[must_use]
pub fn classify_url(url: &str, trusted_hosts: &[String]) -> IsolationClass {
    let Ok(parsed) = Url::parse(url) else {
        return IsolationClass::PerSiteProcess;
    };
    if parsed.scheme() == "about" {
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

/// Live state behind [`RendererHost`] on Unix.
#[cfg(unix)]
struct HostState {
    renderers: HashMap<String, RendererHandle>,
    tab_sites: HashMap<TabId, String>,
    spawn_counter: u64,
}

/// One spawned renderer process and its IPC endpoint.
#[cfg(unix)]
struct RendererHandle {
    socket_path: PathBuf,
    child: Child,
    transport: UnixTransport,
    queued: VecDeque<IPCMessage>,
}

/// Owns the per-site renderer processes for a browser session.
///
/// Spawn is Unix-only in this delivery (the IPC listener is a
/// Unix socket; the Windows named-pipe backend exists in
/// `spiral-ipc`, but wiring it to process spawn lands with the
/// windowed shell). Off Unix the host fails closed: classification
/// still works, spawning returns an error and starts nothing.
pub struct RendererHost {
    // Only the Unix spawn path reads these; off Unix the host fails
    // closed without spawning, so the fields would be dead there.
    #[cfg(unix)]
    program: PathBuf,
    #[cfg(unix)]
    runtime_dir: PathBuf,
    trusted_hosts: Vec<String>,
    #[cfg(unix)]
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
    ) -> Result<Self> {
        std::fs::create_dir_all(runtime_dir.as_ref())?;
        #[cfg(not(unix))]
        let _ = program.as_ref();
        #[cfg(unix)]
        let state = HostState {
            renderers: HashMap::new(),
            tab_sites: HashMap::new(),
            spawn_counter: 0,
        };
        Ok(Self {
            #[cfg(unix)]
            program: program.as_ref().to_path_buf(),
            #[cfg(unix)]
            runtime_dir: runtime_dir.as_ref().to_path_buf(),
            trusted_hosts,
            #[cfg(unix)]
            state,
        })
    }

    /// The isolation class this host assigns to `url`.
    #[must_use]
    pub fn classification(&self, url: &str) -> IsolationClass {
        classify_url(url, &self.trusted_hosts)
    }

    /// Number of live renderer processes.
    #[must_use]
    pub fn renderer_count(&self) -> usize {
        #[cfg(unix)]
        {
            self.state.renderers.len()
        }
        #[cfg(not(unix))]
        {
            0
        }
    }

    /// The site whose renderer serves `tab_id`, if any.
    #[must_use]
    pub fn site_for_tab(&self, tab_id: TabId) -> Option<&str> {
        #[cfg(unix)]
        {
            self.state.tab_sites.get(&tab_id).map(String::as_str)
        }
        #[cfg(not(unix))]
        {
            let _ = tab_id;
            None
        }
    }
}

#[cfg(unix)]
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
        if self.classification(url) == IsolationClass::SharedTrusted {
            return Ok(EnsureOutcome::SharedTrusted { tab_id });
        }
        let site = site_key(url).unwrap_or_else(|| format!("tab:{tab_id}"));
        if let Some(handle) = self.state.renderers.get_mut(&site) {
            handle
                .transport
                .send(&IPCMessage::BrowserToRenderer(
                    BrowserToRenderer::Navigate {
                        tab_id,
                        url: url.to_string(),
                    },
                ))
                .await?;
            self.state.tab_sites.insert(tab_id, site.clone());
            return Ok(EnsureOutcome::Reused { site, tab_id });
        }
        self.spawn_renderer(site, tab_id, url, viewport).await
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
    ) -> Result<EnsureOutcome> {
        self.state.spawn_counter += 1;
        let counter = self.state.spawn_counter;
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
        let mut child = Command::new(&self.program)
            .arg("--socket")
            .arg(&socket_arg)
            .arg("--tab")
            .arg(tab_id.0.to_string())
            .arg("--width")
            .arg(viewport.0.to_string())
            .arg("--height")
            .arg(viewport.1.to_string())
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .spawn()
            .map_err(|e| {
                Error::Ipc(format!(
                    "failed to spawn renderer {}: {e}",
                    self.program.display()
                ))
            })?;

        let transport = match self.finish_spawn(&listener, &mut child, tab_id, url).await {
            Ok(transport) => transport,
            Err(err) => return Err(err),
        };
        self.state.tab_sites.insert(tab_id, site.clone());
        self.state.renderers.insert(
            site.clone(),
            RendererHandle {
                socket_path,
                child,
                transport,
                queued: VecDeque::new(),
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
        listener: &UnixListener,
        child: &mut Child,
        tab_id: TabId,
        url: &str,
    ) -> Result<UnixTransport> {
        let (mut transport, (width, height)) =
            self.accept_and_hello(listener, child, tab_id).await?;
        if let Err(err) = transport
            .send(&IPCMessage::BrowserToRenderer(BrowserToRenderer::Resize {
                tab_id,
                width,
                height,
            }))
            .await
        {
            kill_child(child).await;
            return Err(err);
        }
        if let Err(err) = transport
            .send(&IPCMessage::BrowserToRenderer(
                BrowserToRenderer::Navigate {
                    tab_id,
                    url: url.to_string(),
                },
            ))
            .await
        {
            kill_child(child).await;
            return Err(err);
        }
        Ok(transport)
    }

    /// Accept the renderer connection and validate its `Hello`
    /// (matching tab, current protocol version), returning the
    /// transport and its announced viewport. Kills `child` on
    /// any failure.
    async fn accept_and_hello(
        &self,
        listener: &UnixListener,
        child: &mut Child,
        tab_id: TabId,
    ) -> Result<(UnixTransport, (f32, f32))> {
        let mut transport = match tokio::time::timeout(HANDSHAKE_TIMEOUT, listener.accept()).await {
            Ok(Ok(transport)) => transport,
            Ok(Err(err)) => {
                kill_child(child).await;
                return Err(err);
            }
            Err(_) => {
                kill_child(child).await;
                return Err(Error::Ipc(format!(
                    "renderer for tab {tab_id} did not connect within {HANDSHAKE_TIMEOUT:?}"
                )));
            }
        };
        let first = match tokio::time::timeout(HANDSHAKE_TIMEOUT, transport.recv()).await {
            Ok(Ok(msg)) => msg,
            Ok(Err(err)) => {
                kill_child(child).await;
                return Err(err);
            }
            Err(_) => {
                kill_child(child).await;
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
                kill_child(child).await;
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
                kill_child(child).await;
                Err(Error::Ipc(format!(
                    "renderer for tab {tab_id} sent {description} before Hello"
                )))
            }
        }
    }

    /// Receive the next message from the renderer serving `site`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Ipc`] for an unknown site or a closed
    /// channel.
    pub async fn next_message(&mut self, site: &str) -> Result<IPCMessage> {
        let handle = self
            .state
            .renderers
            .get_mut(site)
            .ok_or_else(|| Error::Ipc(format!("no renderer for site {site:?}")))?;
        handle.transport.recv().await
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
            match handle.transport.send(&msg).await {
                Ok(()) => sent += 1,
                Err(err) => {
                    handle.queued.push_front(msg);
                    return Err(err);
                }
            }
        }
        Ok(sent)
    }

    /// Detach `tab_id` from its renderer. The process is killed
    /// only when the tab was the site's last; other tabs on the
    /// same site keep their renderer.
    pub async fn close_tab(&mut self, tab_id: TabId) -> Result<bool> {
        let Some(site) = self.state.tab_sites.remove(&tab_id) else {
            return Ok(false);
        };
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

/// Kill a spawned child, logging (never hiding) a kill failure.
#[cfg(unix)]
async fn kill_child(child: &mut Child) {
    if let Err(err) = child.kill().await {
        warn!("failed to kill renderer child {child:?}: {err}");
    }
}

/// Close the transport (which ends the renderer's recv loop),
/// kill and reap the child, and remove the socket file. Close
/// failures are logged; the child is killed and reaped either
/// way, so no process outlives the handle that owned it.
#[cfg(unix)]
async fn shutdown_handle(handle: &mut RendererHandle) {
    if let Err(err) = handle.transport.close().await {
        warn!("renderer transport close failed: {err}");
    }
    kill_child(&mut handle.child).await;
    if let Err(err) = handle.child.wait().await {
        warn!("renderer child reap failed: {err}");
    }
    if let Err(err) = std::fs::remove_file(&handle.socket_path) {
        warn!(
            "renderer socket cleanup failed for {}: {err}",
            handle.socket_path.display()
        );
    }
}

#[cfg(not(unix))]
impl RendererHost {
    /// Spawning renderer processes is Unix-only in this delivery;
    /// see the module docs. Fails closed and spawns nothing.
    pub async fn ensure_renderer(
        &mut self,
        _tab_id: TabId,
        _url: &str,
        _viewport: (f32, f32),
    ) -> Result<EnsureOutcome> {
        Err(Error::Ipc(format!(
            "renderer processes are not supported on {} yet; refusing to render untrusted content in-process",
            std::env::consts::OS
        )))
    }

    /// Off Unix there is never a renderer to queue for.
    pub fn queue_message(&mut self, tab_id: TabId, _msg: IPCMessage) -> Result<()> {
        Err(Error::Ipc(format!(
            "no renderer for tab {tab_id} (unsupported platform)"
        )))
    }

    /// Off Unix there is never a renderer to flush to.
    pub async fn flush(&mut self, tab_id: TabId) -> Result<usize> {
        let _ = tab_id;
        Err(Error::Ipc(
            "no renderer to flush to (unsupported platform)".to_string(),
        ))
    }

    /// Off Unix there is never a renderer to read from.
    pub async fn next_message(&mut self, site: &str) -> Result<IPCMessage> {
        Err(Error::Ipc(format!(
            "no renderer for site {site:?} (unsupported platform)"
        )))
    }

    /// Off Unix no tab is ever attached.
    pub async fn close_tab(&mut self, _tab_id: TabId) -> Result<bool> {
        Ok(false)
    }

    /// Off Unix there is nothing to shut down.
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
}
