//! Renderer socket broker (M3-34, ADR 0039).
//!
//! A renderer never dials. Each renderer gets a second channel to
//! the browser (a unix socket / named pipe beside its main IPC
//! endpoint) over which it asks for connections; the browser
//! resolves, applies its policy, dials, and hands the **connected**
//! socket over with `spiral-socket-handoff`. TLS, HTTP and
//! WebSockets stay in the renderer. Because the browser connected
//! the socket, the OS attributes the flow to the browser: on
//! Windows the AppContainer loopback block never applies, and
//! renderer sandboxes can deny network outright (slice 3).
//!
//! Policy is enforced on the browser's own data, never on renderer
//! claims:
//!
//! - **Authentication.** The first frame must carry the per-spawn
//!   token the browser put on the renderer's argv; anything else
//!   closes the channel.
//! - **Navigation binding.** [`BrokerPurpose::Navigation`] is
//!   honoured only while the browser has a navigation in flight
//!   for that tab on this renderer ([`NavigationGrants`]), and for
//!   at most [`NAVIGATION_CONNECT_BUDGET`] connects per navigation.
//!   The host opens a grant each time it sends `Navigate`/`Reload`
//!   and completes one on each `NavigateComplete`; queued
//!   navigations each carry their own budget, and closing the tab
//!   revokes them all.
//! - **WebSockets and subresource fetches** need an open tab and
//!   pass Local Network Access ([`crate::local_network`]): a page
//!   reaches a more private network only with the user's
//!   permission. While the user is being asked the renderer is told
//!   to ask again, so a waiting prompt never blocks the channel.
//!   No page script can open either yet (M3-24).
//! - **DNS and egress** run in the browser: the address checked is
//!   the address dialled (no rebinding window), and the resolved
//!   set is egress-checked as a whole (`DirectConnector`).
//! - **Limits.** Requests are served one at a time per renderer
//!   (one in flight; a renderer's navigations are single-flight
//!   anyway), each under the client's connect timeout, and at most
//!   `spiral_socket_handoff::MAX_UNACKED` sockets await the
//!   renderer's acknowledgement.
//!
//! Every decision is logged (tab, host, port, verdict, peer) —
//! never payload.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use log::{info, warn};
use spiral_core::{
    BrokerFailure, BrokerPurpose, BrokerReply, BrokerRequest, Error, Result, TabId, Url,
};
use spiral_ipc::broker::{decode_reply, decode_request, encode_reply, encode_request};
use spiral_net::Resolver;
use spiral_network::cookies::RequestInfo;
use spiral_network::{
    ConnectError, ConnectErrorKind, ConnectFuture, ConnectPurpose, ConnectRequest, Connector,
    CookieStore, DirectConnector, PermissionWait, SendContext, DEFAULT_MAX_REDIRECTS,
};
use spiral_network::{Origin, StorageKey};
use spiral_socket_handoff::HandoffChannel;
use std::pin::Pin;
use std::time::SystemTime;

use crate::local_network::{Access, Initiator, LocalNetworkAccess};

/// Connects one navigation may make through the broker: the
/// first request, every redirect the client follows
/// ([`DEFAULT_MAX_REDIRECTS`]), an HSTS upgrade hop, and one retry
/// of a stale pooled connection. Pooled reuse makes the usual
/// count lower.
pub const NAVIGATION_CONNECT_BUDGET: u32 = 1 + DEFAULT_MAX_REDIRECTS as u32 + 2;

/// How long a renderer waits before asking again while the user
/// considers a permission prompt.
const PERMISSION_RETRY: Duration = Duration::from_millis(250);

/// Length in bytes of the per-spawn broker token (hex on argv).
const TOKEN_BYTES: usize = 32;

/// A tab's in-flight navigations and the connects they have left.
#[derive(Debug, Clone, Copy)]
struct Grant {
    pending: u32,
    left: u32,
}

/// The navigations a renderer may currently dial for. Shared
/// between the [`crate::RendererHost`] (which opens a grant per
/// navigation it sends and completes one per completion it
/// receives) and the renderer's broker task.
#[derive(Debug, Clone, Default)]
pub struct NavigationGrants {
    state: Arc<Mutex<GrantState>>,
    /// Per-tab dial records (M3-56): owned here so
    /// `revoke` clears a tab's record with its grants.
    dials: TabDialsMap,
}

#[derive(Debug, Default)]
struct GrantState {
    in_flight: HashMap<TabId, Grant>,
    /// Tabs this renderer serves: navigated here and not revoked.
    tabs: HashSet<TabId>,
    /// The page that started each tab's in-flight navigation
    /// (M3-56: the browser's own record, used to judge
    /// SameSite for cookie mediation; never the renderer's
    /// claim). `None` is a typed/bookmarked navigation.
    initiators: HashMap<TabId, Option<Url>>,
    /// The URL the browser asked this tab to navigate to
    /// (M3-56: binds first-party cookie answers and stores
    /// to the recorded target, never a renderer claim).
    targets: HashMap<TabId, Option<Url>>,
    /// The document origin this tab's navigation most
    /// recently dialled to (M3-54 round 2): updated by the
    /// broker on every navigation-purpose dial, so after
    /// redirects it names the site actually shown — the
    /// initiator for links that page later clicks.
    documents: HashMap<TabId, Url>,
    /// Tabs whose current navigation chain has left the
    /// recorded target's site (round 2): their document
    /// origin is not established (a pooled hop back may
    /// dial nothing), so `document()` fails closed.
    document_left_target: HashSet<TabId>,
}

impl NavigationGrants {
    fn state(&self) -> std::sync::MutexGuard<'_, GrantState> {
        // Poisoning only means another thread panicked while
        // holding it; the data is plain counters.
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Record `url` as `tab_id`'s current navigation
    /// document (M3-55 round 2): a form POST adopted in the
    /// destination renderer dials as a subresource, so no
    /// navigation dial ever records its document — without
    /// this the next click's initiator derivation fails
    /// closed forever. Called by the host worker only with
    /// the URL of a frame it has validated and adopted.
    pub fn note_document(&self, tab_id: TabId, url: &Url) {
        self.state().documents.insert(tab_id, url.clone());
    }

    /// The shared per-tab dial records (M3-56 cookie
    /// mediation): the broker policy reads and writes
    /// them here so `revoke` drops a tab's record too.
    pub fn dials(&self) -> &TabDialsMap {
        &self.dials
    }

    /// The host sent a navigation for `tab_id`: one more in flight,
    /// with its own [`NAVIGATION_CONNECT_BUDGET`]. `initiator`
    /// is the browser-recorded page that started it (M3-56).
    pub fn open(&self, tab_id: TabId, initiator: Option<&Url>, target: Option<&Url>) {
        let mut state = self.state();
        state.tabs.insert(tab_id);
        state.initiators.insert(tab_id, initiator.cloned());
        state.targets.insert(tab_id, target.cloned());
        state.document_left_target.remove(&tab_id);
        let grant = state.in_flight.entry(tab_id).or_insert(Grant {
            pending: 0,
            left: 0,
        });
        grant.pending = grant.pending.saturating_add(1);
        grant.left = grant.left.saturating_add(NAVIGATION_CONNECT_BUDGET);
    }

    /// The recorded initiator page for `tab_id`'s in-flight
    /// navigation, if any (browser-side record, M3-56).
    pub fn initiator(&self, tab_id: TabId) -> Option<Url> {
        self.state().initiators.get(&tab_id).cloned().flatten()
    }

    /// The browser-recorded navigation target URL for
    /// `tab_id` (M3-56 cookie binding).
    pub fn target(&self, tab_id: TabId) -> Option<Url> {
        self.state().targets.get(&tab_id).cloned().flatten()
    }

    /// The origin of the document this tab's navigation
    /// most recently dialled (M3-54 round 2): after
    /// redirects, the site actually shown.
    pub fn document(&self, tab_id: TabId) -> Option<Url> {
        let state = self.state();
        if state.document_left_target.contains(&tab_id) {
            return None;
        }
        state.documents.get(&tab_id).cloned()
    }

    /// One of `tab_id`'s navigations completed. The budget left
    /// never exceeds what the remaining navigations were granted.
    pub fn complete(&self, tab_id: TabId) {
        let mut state = self.state();
        let finished = match state.in_flight.get_mut(&tab_id) {
            Some(grant) => {
                grant.pending = grant.pending.saturating_sub(1);
                if grant.pending == 0 {
                    true
                } else {
                    grant.left = grant.left.min(grant.pending * NAVIGATION_CONNECT_BUDGET);
                    false
                }
            }
            None => false,
        };
        if finished {
            state.in_flight.remove(&tab_id);
            // The initiator record deliberately survives
            // completion: a reload of this navigation (which
            // carries no initiator of its own) must judge
            // SameSite against the page that started it
            // (M3-49/M3-56). It is replaced at the next
            // open() and dropped at revoke().
        }
    }

    /// The tab closed or left for another renderer: it may no longer
    /// connect through this one. Keeps any recorded `dialled` endpoints
    /// so a tab that returns later in a redirect chain and reuses a
    /// pooled connection still binds `cookie_store` (M3-37); call
    /// [`Self::clear_dials`] when the tab is permanently closed.
    pub fn revoke(&self, tab_id: TabId) {
        {
            let mut state = self.state();
            state.in_flight.remove(&tab_id);
            state.tabs.remove(&tab_id);
            state.initiators.remove(&tab_id);
            state.targets.remove(&tab_id);
            state.documents.remove(&tab_id);
            state.document_left_target.remove(&tab_id);
        }
        if let Some(record) = self
            .dials
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_mut(&tab_id)
        {
            record.chain_anchored = false;
            record.current_site = None;
        }
    }

    /// Drop all dial records for `tab_id` when the tab closes.
    pub fn clear_dials(&self, tab_id: TabId) {
        self.dials
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&tab_id);
    }

    /// Whether this renderer serves `tab_id`.
    fn serves(&self, tab_id: TabId) -> bool {
        self.state().tabs.contains(&tab_id)
    }

    /// Connects left for `tab_id`, if a navigation is in flight.
    #[must_use]
    pub fn remaining(&self, tab_id: TabId) -> Option<u32> {
        self.state().in_flight.get(&tab_id).map(|grant| grant.left)
    }

    /// Spend one connect for `tab_id`. `false` when no navigation
    /// is in flight or the budget is spent.
    fn spend(&self, tab_id: TabId) -> bool {
        match self.state().in_flight.get_mut(&tab_id) {
            Some(grant) if grant.left > 0 => {
                grant.left -= 1;
                true
            }
            _ => false,
        }
    }
}

/// A fresh per-spawn broker token (hex, from the OS CSPRNG).
///
/// # Errors
///
/// [`Error::Crypto`] if the CSPRNG is unavailable.
pub fn new_token() -> Result<String> {
    let bytes = spiral_crypto::Crypto::new().random_bytes(TOKEN_BYTES)?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// Compare tokens without an early exit on the first difference.
fn token_matches(expected: &str, given: &str) -> bool {
    let (a, b) = (expected.as_bytes(), given.as_bytes());
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn failure_kind(kind: ConnectErrorKind) -> BrokerFailure {
    match kind {
        ConnectErrorKind::Dns => BrokerFailure::Dns,
        ConnectErrorKind::Denied => BrokerFailure::Denied,
        ConnectErrorKind::LocalNetworkAccess => BrokerFailure::LocalNetworkAccess,
        ConnectErrorKind::Refused => BrokerFailure::Refused,
        ConnectErrorKind::TimedOut => BrokerFailure::TimedOut,
        ConnectErrorKind::Unreachable => BrokerFailure::Unreachable,
        _ => BrokerFailure::Other,
    }
}

fn connect_kind(kind: BrokerFailure) -> ConnectErrorKind {
    match kind {
        BrokerFailure::Dns => ConnectErrorKind::Dns,
        BrokerFailure::Denied => ConnectErrorKind::Denied,
        BrokerFailure::Refused => ConnectErrorKind::Refused,
        BrokerFailure::TimedOut => ConnectErrorKind::TimedOut,
        BrokerFailure::Unreachable => ConnectErrorKind::Unreachable,
        BrokerFailure::LocalNetworkAccess | BrokerFailure::PermissionPending => {
            ConnectErrorKind::LocalNetworkAccess
        }
        BrokerFailure::Other => ConnectErrorKind::Other,
    }
}

fn ipc(context: &str, err: impl std::fmt::Display) -> Error {
    Error::Ipc(format!("broker {context}: {err}"))
}

/// What the browser has actually dialled for one tab
/// (M3-56): every (scheme, host, port) it connected,
/// with the purposes it dialled them for, so
/// `Set-Cookie` hand-offs bind to the *set* of dialled
/// origins — a pooled connection reused after an
/// interleaved dial to another host still has its
/// original dial recorded. `current_site` is the site
/// of the most recent anchored navigation dial: a
/// best-effort record of the current document's site,
/// used only to choose the top site partitioned
/// cookies are stored under — never to grant
/// first-party rights, because the dial list is
/// renderer-requested and the browser cannot tell a
/// redirect hop from a fabricated dial (round 3).
#[derive(Debug, Clone, Default)]
pub struct TabDials {
    dialled: HashMap<(String, String, u16), Vec<BrokerPurpose>>,
    /// Whether this tab's navigation dials have anchored
    /// (dialled the recorded target's site or the spawn
    /// site) yet.
    chain_anchored: bool,
    current_site: Option<Origin>,
}

fn bare_host(host: &str) -> String {
    host.trim_start_matches('[')
        .trim_end_matches(']')
        .to_ascii_lowercase()
}

/// The one explicit cross-scheme first-party rule
/// (M3-56 round 3): an `http://host` spawn/target site
/// may answer and store for the matching `https://host`
/// site, so a same-host scheme upgrade keeps sign-in.
/// Same registrable host, upgrade direction only;
/// downgrades never qualify.
fn is_scheme_upgrade(claimed_site: &Origin, reference_site: &Origin) -> bool {
    claimed_site.scheme() == "https"
        && reference_site.scheme() == "http"
        && claimed_site.host() == reference_site.host()
}

impl TabDials {
    /// Purposes this tab has dialled `(scheme, host, port)`
    /// for, if the browser ever connected there.
    fn purposes(&self, scheme: &str, host: &str, port: u16) -> Option<&[BrokerPurpose]> {
        self.dialled
            .get(&(scheme.to_ascii_lowercase(), bare_host(host), port))
            .map(Vec::as_slice)
    }
}

/// Per-tab dial records for one renderer (M3-56).
pub type TabDialsMap = Arc<Mutex<HashMap<TabId, TabDials>>>;

/// What one renderer's connects are decided on.
#[derive(Clone)]
pub struct BrokerPolicy {
    /// Navigations it may dial for.
    pub grants: NavigationGrants,
    /// What the browser knows about its documents.
    pub initiator: Initiator,
    /// The profile's Local Network Access permissions.
    pub local_network: LocalNetworkAccess,
    /// The browser-owned cookie store for this renderer
    /// (M3-56, ADR 0046): queries and stores are decided
    /// against it here, in the browser process.
    pub cookies: Arc<dyn CookieStore>,
    /// The site this renderer was spawned for, parsed from
    /// its site key; `None` for the per-tab fallback key
    /// (no usable host), where cookie mediation refuses.
    pub site: Option<Origin>,
}

impl BrokerPolicy {
    /// A snapshot of what the browser has dialled for
    /// `tab_id` (empty when it dialled nothing here).
    fn dials_for(&self, tab_id: TabId) -> TabDials {
        self.grants
            .dials()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&tab_id)
            .cloned()
            .unwrap_or_default()
    }

    /// Record one successful dial in the browser's own
    /// per-tab record (M3-56). Anchored navigation dials
    /// update the best-effort current document site used
    /// only to choose partition tops — never first-party
    /// rights (round 3: dials are renderer-requested).
    fn record_dial(
        &self,
        tab_id: TabId,
        scheme: &str,
        host: &str,
        port: u16,
        purpose: BrokerPurpose,
    ) {
        let target = self.grants.target(tab_id);
        let anchor_site = target
            .as_ref()
            .and_then(|url| Origin::parse(&url.as_str()))
            .map(|origin| spiral_network::psl::site_for_origin(&origin))
            .or_else(|| self.site.as_ref().map(spiral_network::psl::site_for_origin));
        let dial_origin = {
            let host_text = if host.contains(':') && !host.starts_with('[') {
                format!("[{host}]")
            } else {
                host.to_string()
            };
            Origin::parse(&format!("{scheme}://{host_text}:{port}"))
        };
        let mut dials = self
            .grants
            .dials()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let record = dials.entry(tab_id).or_default();
        let key = (scheme.to_ascii_lowercase(), bare_host(host), port);
        let purposes = record.dialled.entry(key).or_default();
        if !purposes.contains(&purpose) {
            purposes.push(purpose);
        }
        if purpose != BrokerPurpose::Navigation {
            return;
        }
        let Some(dial_origin) = dial_origin else {
            return;
        };
        let dial_site = spiral_network::psl::site_for_origin(&dial_origin);
        let spawn_site = self.site.as_ref().map(spiral_network::psl::site_for_origin);
        if anchor_site.as_ref() == Some(&dial_site) || spawn_site.as_ref() == Some(&dial_site) {
            record.chain_anchored = true;
        }
        if record.chain_anchored {
            record.current_site = Some(dial_site.clone());
        }
        if anchor_site.as_ref() != Some(&dial_site) && spawn_site.as_ref() != Some(&dial_site) {
            self.grants.state().document_left_target.insert(tab_id);
        }
        let host_text = if host.contains(':') && !host.starts_with('[') {
            format!("[{host}]")
        } else {
            host.to_string()
        };
        if let Ok(url) = Url::parse(&format!("{scheme}://{host_text}:{port}")) {
            self.grants.state().documents.insert(tab_id, url);
        }
    }

    /// The site cookie mediation judges subresources
    /// against for `tab_id`: the current document's site
    /// (the most recent in-chain navigation dial), else
    /// the recorded target's, else the spawn site.
    fn document_site(&self, tab_id: TabId, target_site: &Option<Origin>) -> Option<Origin> {
        self.dials_for(tab_id)
            .current_site
            .or_else(|| target_site.clone())
            .or_else(|| self.site.as_ref().map(spiral_network::psl::site_for_origin))
    }

    /// Decide and, if allowed, dial one connect.
    async fn connect<R: Resolver>(
        &self,
        direct: &DirectConnector<R>,
        tab_id: TabId,
        host: &str,
        port: u16,
        scheme: &str,
        purpose: BrokerPurpose,
    ) -> std::result::Result<tokio::net::TcpStream, (BrokerFailure, String)> {
        let failed = |err: ConnectError| (failure_kind(err.kind), err.to_string());
        let no_document = || {
            let message = format!("tab {tab_id} has no document in this renderer");
            (BrokerFailure::Denied, message)
        };
        if purpose == BrokerPurpose::Navigation {
            if !self.grants.spend(tab_id) {
                return Err((
                    BrokerFailure::Denied,
                    format!("no navigation in flight for tab {tab_id} (or its {NAVIGATION_CONNECT_BUDGET}-connect budget is spent)"),
                ));
            }
        } else if !self.grants.serves(tab_id) {
            return Err(no_document());
        }
        let addresses = direct.resolve(host).await.map_err(failed)?;
        if purpose != BrokerPurpose::Navigation {
            // The tab may have left while the name resolved; a
            // question raised now would outlive its page.
            if !self.grants.serves(tab_id) {
                return Err(no_document());
            }
            match self
                .local_network
                .check(&self.initiator, tab_id, &addresses)
            {
                Access::Allowed => {}
                Access::Denied(why) => return Err((BrokerFailure::LocalNetworkAccess, why)),
                Access::Pending => {
                    return Err((
                        BrokerFailure::PermissionPending,
                        "waiting for the user's permission".to_string(),
                    ))
                }
            }
        }
        let stream = direct.dial_first(&addresses, port).await.map_err(failed)?;
        // The browser's own record of what it connected,
        // for binding later cookie hand-offs to these
        // dials (M3-56); recorded before hand-off.
        self.record_dial(tab_id, scheme, host, port, purpose);
        if purpose == BrokerPurpose::Navigation {
            let peer = stream
                .peer_addr()
                .map_err(|e| (BrokerFailure::Other, format!("peer address: {e}")))?;
            self.initiator.record_navigation(host, port, peer.ip());
        }
        Ok(stream)
    }

    /// Answer a renderer's cookie query from the browser's
    /// own records (M3-56, ADR 0046): the storage key and
    /// SameSite context are recomputed here — the site this
    /// renderer was spawned for, the recorded navigation
    /// initiator — never from the renderer's claims alone.
    /// Anything unparseable or for a tab this renderer does
    /// not serve answers with no cookies (fail closed).
    async fn cookie_query(
        &self,
        tab_id: TabId,
        url: &str,
        top_level: bool,
        method_is_get: bool,
        client_same_site: bool,
        client_partitioned: bool,
    ) -> String {
        if !self.grants.serves(tab_id) {
            return String::new();
        }
        let (Some(parsed), Some(origin), Some(site)) =
            (Url::parse(url).ok(), Origin::parse(url), self.site.as_ref())
        else {
            return String::new();
        };
        let renderer_site = spiral_network::psl::site_for_origin(site);
        let origin_site = spiral_network::psl::site_for_origin(&origin);
        let target_site = self
            .grants
            .target(tab_id)
            .and_then(|target| Origin::parse(&target.as_str()))
            .map(|target_origin| spiral_network::psl::site_for_origin(&target_origin));
        // First-party rights come only from browser
        // records that predate any renderer claim: the
        // spawn site, the recorded navigation target's
        // site, or the narrow same-host http→https upgrade
        // of either. Dialled origins never grant them
        // (round 3: the renderer chooses its dials, so a
        // dialled "redirect hop" is indistinguishable from
        // a fabricated one; cross-site redirect cookies
        // fail closed pending M3-66).
        let own_site = origin_site == renderer_site
            || target_site.as_ref() == Some(&origin_site)
            || is_scheme_upgrade(&origin_site, &renderer_site)
            || target_site
                .as_ref()
                .is_some_and(|target| is_scheme_upgrade(&origin_site, target));
        let (key, same_site) = if client_partitioned {
            // Round 4: the client's partitioned verdict
            // vetoes first-party treatment outright. An
            // honest client partitions exactly when the
            // embedding document is another site (e.g. a
            // document that arrived by cross-site redirect
            // loading the origin as a subresource), so the
            // origin's Strict cookies stay home; a lying
            // claim only ever withholds more.
            let document_site = self
                .document_site(tab_id, &target_site)
                .unwrap_or_else(|| renderer_site.clone());
            (StorageKey::partitioned(origin, document_site), false)
        } else if top_level {
            if !own_site {
                return String::new();
            }
            // Mirrors the client's navigation branch: the
            // recorded initiator page decides same-site (a
            // reload retains the initiator that started the
            // navigation, so a cross-site form's reload still
            // withholds Strict cookies — M3-49), ANDed with
            // the client's own verdict (round 4: claims
            // narrow, never widen).
            let same = client_same_site
                && self.grants.initiator(tab_id).is_none_or(|initiator| {
                    spiral_network::policy::is_same_site(&initiator, &parsed)
                });
            (StorageKey::first_party(origin), same)
        } else if own_site {
            (StorageKey::first_party(origin), client_same_site)
        } else {
            // Partitioned subresources ride under the
            // current document's best-effort site (the most
            // recent anchored navigation dial, else the
            // recorded target or spawn site). That choice
            // only selects a partition top — it can withhold
            // or mis-partition, never widen release.
            let document_site = self
                .document_site(tab_id, &target_site)
                .unwrap_or_else(|| renderer_site.clone());
            (StorageKey::partitioned(origin, document_site), false)
        };
        let context = SendContext {
            same_site,
            top_level,
            method_is_get,
        };
        self.cookies
            .cookie_header(
                url,
                &RequestInfo::from_url(&parsed),
                &key,
                context,
                SystemTime::now(),
            )
            .await
    }

    /// Store `Set-Cookie` values handed back by a renderer
    /// (M3-56): accepted only for an origin this tab has
    /// dialled through this broker (any earlier dial, so
    /// pooled reuse after interleaved dials still binds),
    /// under a key recomputed here from the browser's
    /// records.
    async fn cookie_store(
        &self,
        tab_id: TabId,
        url: &str,
        headers: &[String],
        client_partitioned: bool,
    ) {
        if !self.grants.serves(tab_id) || headers.is_empty() {
            return;
        }
        let (Some(parsed), Some(origin), Some(site)) =
            (Url::parse(url).ok(), Origin::parse(url), self.site.as_ref())
        else {
            return;
        };
        let url_host = parsed.host_str().unwrap_or_default();
        let url_port = parsed.port_or_known_default().unwrap_or(0);
        let dials = self.dials_for(tab_id);
        let Some(_purposes) = dials.purposes(parsed.scheme(), &url_host, url_port) else {
            warn!(
                "broker: cookie store for tab {tab_id} refused: {url} was never dialled for this tab"
            );
            return;
        };
        let renderer_site = spiral_network::psl::site_for_origin(site);
        let origin_site = spiral_network::psl::site_for_origin(&origin);
        let target_site = self
            .grants
            .target(tab_id)
            .and_then(|target| Origin::parse(&target.as_str()))
            .map(|target_origin| spiral_network::psl::site_for_origin(&target_origin));
        let document_site = self
            .document_site(tab_id, &target_site)
            .unwrap_or_else(|| renderer_site.clone());
        // First-party storage is bound like the query
        // path: spawn site, recorded target's site, or
        // the narrow scheme upgrade of either. A dial —
        // however anchored — never qualifies on its own
        // (round 3): the renderer chooses its dials, so
        // dial-derived first-party storage would be
        // session fixation by construction. Anything else
        // partitions under the current document site,
        // invisible to a future first-party visit.
        let eligible_first = !client_partitioned
            && (origin_site == renderer_site
                || target_site.as_ref() == Some(&origin_site)
                || is_scheme_upgrade(&origin_site, &renderer_site)
                || target_site
                    .as_ref()
                    .is_some_and(|target| is_scheme_upgrade(&origin_site, target)));
        let key = if eligible_first {
            StorageKey::first_party(origin)
        } else {
            StorageKey::partitioned(origin, document_site)
        };
        let rejected = self
            .cookies
            .store_response_cookies(
                url,
                headers,
                &RequestInfo::from_url(&parsed),
                &key,
                SystemTime::now(),
            )
            .await;
        if !rejected.is_empty() {
            // Counts only: cookie values never reach logs.
            log::debug!(
                "broker: tab {tab_id} cookie store rejected {} value(s) for {url}",
                rejected.len()
            );
        }
    }
}

/// Serve one renderer's broker channel until it closes: check the
/// token, then answer each `Connect` under the module's policy,
/// dialling with `direct`. Returns `Ok` on a clean close.
///
/// # Errors
///
/// A missing or wrong token, a malformed frame, or a transport
/// failure; the channel is closed either way (the renderer can no
/// longer dial).
pub async fn serve_broker<R: Resolver>(
    mut channel: HandoffChannel,
    token: &str,
    policy: BrokerPolicy,
    direct: DirectConnector<R>,
) -> Result<()> {
    let first = channel
        .recv()
        .await
        .map_err(|e| ipc("recv", e))?
        .ok_or_else(|| ipc("hello", "channel closed before the token"))?;
    match decode_request(&first.payload)? {
        BrokerRequest::Hello { token: given } if token_matches(token, &given) => {}
        _ => return Err(ipc("hello", "missing or wrong token; closing")),
    }
    while let Some(frame) = channel.recv().await.map_err(|e| ipc("recv", e))? {
        if frame.socket.is_some() {
            return Err(ipc("recv", "renderer sent a socket"));
        }
        match decode_request(&frame.payload)? {
            BrokerRequest::Hello { .. } => {
                return Err(ipc("recv", "second hello"));
            }
            BrokerRequest::CookieQuery {
                id,
                tab_id,
                url,
                top_level,
                method_is_get,
                client_same_site,
                client_partitioned,
            } => {
                let header = policy
                    .cookie_query(
                        tab_id,
                        &url,
                        top_level,
                        method_is_get,
                        client_same_site,
                        client_partitioned,
                    )
                    .await;
                channel
                    .send(&encode_reply(&BrokerReply::Cookies { id, header })?, None)
                    .await
                    .map_err(|e| ipc("send", e))?;
            }
            BrokerRequest::CookieStore {
                id,
                tab_id,
                url,
                headers,
                client_partitioned,
            } => {
                policy
                    .cookie_store(tab_id, &url, &headers, client_partitioned)
                    .await;
                channel
                    .send(&encode_reply(&BrokerReply::CookieStored { id })?, None)
                    .await
                    .map_err(|e| ipc("send", e))?;
            }
            BrokerRequest::Connect {
                id,
                tab_id,
                host,
                port,
                scheme,
                purpose,
            } => {
                let connected = policy
                    .connect(&direct, tab_id, &host, port, &scheme, purpose)
                    .await
                    .and_then(|stream| {
                        let peer = stream.peer_addr();
                        let socket = stream
                            .into_std()
                            .map_err(|e| (BrokerFailure::Other, format!("socket: {e}")))?;
                        Ok((socket, peer))
                    });
                // The channel keeps its own duplicate of a sent socket until
                // the renderer acknowledges; ours closes here.
                let reply = match connected {
                    Ok((socket, peer)) => {
                        let peer = peer.map_or_else(|_| "?".to_string(), |a| a.to_string());
                        info!("broker: tab {tab_id} {host}:{port} {purpose:?} connected to {peer}");
                        channel
                            .send(
                                &encode_reply(&BrokerReply::Connected { id })?,
                                Some(&socket),
                            )
                            .await
                    }
                    Err((kind, message)) => {
                        if kind != BrokerFailure::PermissionPending {
                            warn!(
                                "broker: tab {tab_id} {host}:{port} {purpose:?} {kind:?}: {message}"
                            );
                        }
                        channel
                            .send(
                                &encode_reply(&BrokerReply::Failed { id, kind, message })?,
                                None,
                            )
                            .await
                    }
                };
                reply.map_err(|e| ipc("send", e))?;
            }
        }
    }
    Ok(())
}

/// The renderer's end of the broker channel, shared by every tab
/// session in the process. Requests are serialised.
pub struct BrokerClient {
    channel: tokio::sync::Mutex<HandoffChannel>,
    next_id: AtomicU64,
}

impl BrokerClient {
    /// Present `token` on `channel` and wrap it.
    ///
    /// # Errors
    ///
    /// [`Error::Ipc`] if the hello cannot be sent.
    pub async fn hello(mut channel: HandoffChannel, token: &str) -> Result<Arc<Self>> {
        let hello = encode_request(&BrokerRequest::Hello {
            token: token.to_string(),
        })?;
        channel
            .send(&hello, None)
            .await
            .map_err(|e| ipc("hello", e))?;
        Ok(Arc::new(Self {
            channel: tokio::sync::Mutex::new(channel),
            next_id: AtomicU64::new(1),
        }))
    }

    /// Ask until the browser decides; a permission prompt can take
    /// as long as the user does. While a prompt is unanswered the
    /// wait is recorded (M3-36, [`PermissionWait`]) so the client's
    /// request timeout excludes the deciding time.
    async fn connect(
        self: &Arc<Self>,
        tab_id: TabId,
        request: &ConnectRequest,
    ) -> std::result::Result<tokio::net::TcpStream, ConnectError> {
        let purpose = match request.purpose {
            ConnectPurpose::Fetch { top_level: true } => BrokerPurpose::Navigation,
            ConnectPurpose::Fetch { top_level: false } => BrokerPurpose::Subresource,
            ConnectPurpose::WebSocket => BrokerPurpose::WebSocket,
        };
        let other = |e: Error| ConnectError::new(ConnectErrorKind::Other, e.to_string());
        // One record per connect, from the first unanswered prompt
        // until the connect resolves; dropping it records the wait.
        let mut permission_wait: Option<PermissionWait> = None;
        loop {
            let (client, host, port, scheme) = (
                Arc::clone(self),
                request.host.clone(),
                request.port,
                request.scheme.clone(),
            );
            // Its own task: a caller that gives up mid-exchange must
            // not leave a half-read reply for the next request.
            let exchange =
                tokio::spawn(
                    async move { client.exchange(tab_id, host, port, scheme, purpose).await },
                );
            match exchange
                .await
                .map_err(|e| other(ipc("exchange", e)))?
                .map_err(other)?
            {
                Ok(stream) => return Ok(stream),
                Err((BrokerFailure::PermissionPending, _)) => {
                    permission_wait.get_or_insert_with(PermissionWait::new);
                    tokio::time::sleep(PERMISSION_RETRY).await;
                }
                Err((kind, message)) => return Err(ConnectError::new(connect_kind(kind), message)),
            }
        }
    }

    /// One request and its reply. The outer error is a broken
    /// channel, the inner one the browser's answer.
    async fn exchange(
        &self,
        tab_id: TabId,
        host: String,
        port: u16,
        scheme: String,
        purpose: BrokerPurpose,
    ) -> Result<std::result::Result<tokio::net::TcpStream, (BrokerFailure, String)>> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let payload = encode_request(&BrokerRequest::Connect {
            id,
            tab_id,
            host,
            port,
            scheme,
            purpose,
        })?;
        let mut channel = self.channel.lock().await;
        channel
            .send(&payload, None)
            .await
            .map_err(|e| ipc("send", e))?;
        let frame = channel
            .recv()
            .await
            .map_err(|e| ipc("recv", e))?
            .ok_or_else(|| ipc("recv", "channel closed"))?;
        match (decode_reply(&frame.payload)?, frame.socket) {
            (BrokerReply::Connected { id: got }, Some(socket)) if got == id => {
                socket.set_nonblocking(true)?;
                Ok(Ok(tokio::net::TcpStream::from_std(socket)?))
            }
            (
                BrokerReply::Failed {
                    id: got,
                    kind,
                    message,
                },
                None,
            ) if got == id => Ok(Err((kind, message))),
            _ => Err(ipc("reply", "out of step with the request")),
        }
    }

    /// Ask the browser-owned cookie store for the `Cookie`
    /// header value for `url` (M3-56, ADR 0046). Any
    /// channel failure answers empty (no cookies sent),
    /// never an error the request must die on. The
    /// exchange runs in its own task (like `connect`): a
    /// caller that times out and gives up must not leave
    /// the reply unread for the next request to trip over
    /// (round 2 — the subresource loader's budget timeout
    /// wraps the whole fetch, cookie calls included).
    pub async fn cookie_query(
        self: &Arc<Self>,
        tab_id: TabId,
        url: &str,
        top_level: bool,
        method_is_get: bool,
        client_same_site: bool,
        client_partitioned: bool,
    ) -> String {
        let client = Arc::clone(self);
        let url = url.to_string();
        tokio::spawn(async move {
            client
                .cookie_query_exchange(
                    tab_id,
                    &url,
                    top_level,
                    method_is_get,
                    client_same_site,
                    client_partitioned,
                )
                .await
        })
        .await
        .unwrap_or_default()
    }

    async fn cookie_query_exchange(
        &self,
        tab_id: TabId,
        url: &str,
        top_level: bool,
        method_is_get: bool,
        client_same_site: bool,
        client_partitioned: bool,
    ) -> String {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let Ok(payload) = encode_request(&BrokerRequest::CookieQuery {
            id,
            tab_id,
            url: url.to_string(),
            top_level,
            method_is_get,
            client_same_site,
            client_partitioned,
        }) else {
            return String::new();
        };
        let mut channel = self.channel.lock().await;
        if channel.send(&payload, None).await.is_err() {
            return String::new();
        }
        match channel.recv().await {
            Ok(Some(frame)) => match decode_reply(&frame.payload) {
                Ok(BrokerReply::Cookies { id: got, header }) if got == id => header,
                _ => String::new(),
            },
            _ => String::new(),
        }
    }

    /// Hand `Set-Cookie` values from a response to `url`
    /// back to the browser-owned store (M3-56). Fire and
    /// acknowledge: storage failures are the browser's to
    /// log, never the response's failure. Cancel-safe like
    /// `cookie_query`: the exchange runs in its own task
    /// so an abandoned caller cannot desync the channel.
    pub async fn cookie_store(
        self: &Arc<Self>,
        tab_id: TabId,
        url: &str,
        headers: &[String],
        client_partitioned: bool,
    ) {
        let client = Arc::clone(self);
        let (url, headers) = (url.to_string(), headers.to_vec());
        let _ = tokio::spawn(async move {
            client
                .cookie_store_exchange(tab_id, &url, &headers, client_partitioned)
                .await
        })
        .await;
    }

    async fn cookie_store_exchange(
        &self,
        tab_id: TabId,
        url: &str,
        headers: &[String],
        client_partitioned: bool,
    ) {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let Ok(payload) = encode_request(&BrokerRequest::CookieStore {
            id,
            tab_id,
            url: url.to_string(),
            headers: headers.to_vec(),
            client_partitioned,
        }) else {
            return;
        };
        let mut channel = self.channel.lock().await;
        if channel.send(&payload, None).await.is_err() {
            return;
        }
        let _ = channel.recv().await;
    }
}

/// The renderer's [`CookieStore`]: every lookup and store
/// is mediated by the browser over the broker channel
/// (M3-56, ADR 0046), so no cookie values are retained in
/// this process beyond the header text of the request
/// being written.
pub struct BrokerCookieStore {
    client: Arc<BrokerClient>,
    tab_id: TabId,
}

impl BrokerCookieStore {
    /// Mediate cookies for `tab_id` through `client`.
    #[must_use]
    pub fn new(client: Arc<BrokerClient>, tab_id: TabId) -> Self {
        Self { client, tab_id }
    }
}

impl CookieStore for BrokerCookieStore {
    fn cookie_header<'a>(
        &'a self,
        url: &'a str,
        _request: &'a RequestInfo,
        key: &'a StorageKey,
        context: SendContext,
        _now: SystemTime,
    ) -> Pin<Box<dyn std::future::Future<Output = String> + Send + 'a>> {
        Box::pin(async move {
            self.client
                .cookie_query(
                    self.tab_id,
                    url,
                    context.top_level,
                    context.method_is_get,
                    context.same_site,
                    key.is_partitioned(),
                )
                .await
        })
    }

    fn store_response_cookies<'a>(
        &'a self,
        url: &'a str,
        headers: &'a [String],
        _request: &'a RequestInfo,
        key: &'a StorageKey,
        _now: SystemTime,
    ) -> Pin<
        Box<
            dyn std::future::Future<Output = Vec<spiral_network::cookies::CookieReject>>
                + Send
                + 'a,
        >,
    > {
        Box::pin(async move {
            self.client
                .cookie_store(self.tab_id, url, headers, key.is_partitioned())
                .await;
            Vec::new()
        })
    }
}

/// A tab's [`Connector`]: every dial goes through the broker.
pub struct BrokeredConnector {
    client: Arc<BrokerClient>,
    tab_id: TabId,
}

impl BrokeredConnector {
    /// Dial for `tab_id` through `client`.
    #[must_use]
    pub fn new(client: Arc<BrokerClient>, tab_id: TabId) -> Self {
        Self { client, tab_id }
    }
}

impl Connector for BrokeredConnector {
    fn connect<'a>(&'a self, request: &'a ConnectRequest) -> ConnectFuture<'a> {
        Box::pin(self.client.connect(self.tab_id, request))
    }
}

/// The resolver a brokered client carries: it refuses, because a
/// renderer never resolves (the browser does, in the broker).
#[derive(Debug, Clone, Copy, Default)]
pub struct BrokerOnlyResolver;

impl Resolver for BrokerOnlyResolver {
    fn resolve(
        &self,
        domain: &str,
    ) -> impl std::future::Future<Output = Result<Vec<std::net::IpAddr>>> + Send {
        let message = format!("renderer does not resolve {domain:?}; the browser's broker dials");
        async move { Err(Error::Network(message)) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grants_are_per_tab_and_budgeted() {
        let grants = NavigationGrants::default();
        assert!(!grants.spend(TabId(1)), "nothing in flight");
        grants.open(TabId(1), None, None);
        for _ in 0..NAVIGATION_CONNECT_BUDGET {
            assert!(grants.spend(TabId(1)));
        }
        assert!(!grants.spend(TabId(1)), "budget spent");
        assert!(!grants.spend(TabId(2)), "other tab has no grant");
        grants.complete(TabId(1));
        assert_eq!(grants.remaining(TabId(1)), None, "completed");
    }

    #[test]
    fn queued_navigations_keep_their_own_grants() {
        let grants = NavigationGrants::default();
        grants.open(TabId(1), None, None);
        grants.open(TabId(1), None, None);
        assert_eq!(
            grants.remaining(TabId(1)),
            Some(2 * NAVIGATION_CONNECT_BUDGET)
        );
        assert!(grants.spend(TabId(1)));
        // The first completes: the second still has a full budget,
        // never more.
        grants.complete(TabId(1));
        assert_eq!(grants.remaining(TabId(1)), Some(NAVIGATION_CONNECT_BUDGET));
        grants.complete(TabId(1));
        assert_eq!(grants.remaining(TabId(1)), None);
        // Revoke drops everything at once.
        grants.open(TabId(1), None, None);
        grants.open(TabId(1), None, None);
        grants.revoke(TabId(1));
        assert!(!grants.spend(TabId(1)));
    }

    fn cookie_policy(site_url: &str, cookies: Arc<dyn CookieStore>) -> BrokerPolicy {
        BrokerPolicy {
            grants: NavigationGrants::default(),
            initiator: Initiator::new(site_url),
            local_network: LocalNetworkAccess::interactive(None),
            cookies,
            site: Origin::parse(site_url),
        }
    }

    async fn store_first_party(policy: &BrokerPolicy, url: &str, header: &str) {
        let parsed = Url::parse(url).unwrap();
        let origin = Origin::parse(url).unwrap();
        let key = StorageKey::first_party(origin);
        policy
            .cookies
            .store_response_cookies(
                url,
                &[header.to_string()],
                &RequestInfo::from_url(&parsed),
                &key,
                SystemTime::now(),
            )
            .await;
    }

    #[tokio::test]
    async fn top_level_cookie_query_is_bound_to_browser_records() {
        let cookies: Arc<dyn CookieStore> = Arc::new(spiral_network::LocalCookieStore::new(
            spiral_network::CookieJar::new(),
        ));
        let evil = cookie_policy("https://evil.example", Arc::clone(&cookies));
        store_first_party(
            &evil,
            "https://bank.example/",
            "sid=secret; Path=/; HttpOnly; SameSite=Strict",
        )
        .await;
        store_first_party(&evil, "https://evil.example/", "own=1; Path=/").await;
        let target = Url::parse("https://evil.example/").unwrap();
        evil.grants.open(TabId(1), None, Some(&target));
        // A renderer spawned for evil.example claiming a
        // top-level query for bank.example gets nothing,
        // HttpOnly/Strict included (review round 1).
        assert_eq!(
            evil.cookie_query(TabId(1), "https://bank.example/", true, true, true, false)
                .await,
            ""
        );
        // Its own spawn site still answers.
        assert!(evil
            .cookie_query(TabId(1), "https://evil.example/", true, true, true, false)
            .await
            .contains("own=1"));
        // And so does the site the browser recorded as this
        // tab's navigation target.
        let bank_target = Url::parse("https://bank.example/").unwrap();
        evil.grants.open(TabId(2), None, Some(&bank_target));
        assert!(evil
            .cookie_query(TabId(2), "https://bank.example/", true, true, true, false)
            .await
            .contains("sid=secret"));
    }

    #[tokio::test]
    async fn navigation_cookie_store_is_bound_to_recorded_target() {
        let cookies: Arc<dyn CookieStore> = Arc::new(spiral_network::LocalCookieStore::new(
            spiral_network::CookieJar::new(),
        ));
        let evil = cookie_policy("https://evil.example", Arc::clone(&cookies));
        let evil_target = Url::parse("https://evil.example/").unwrap();
        evil.grants.open(TabId(1), None, Some(&evil_target));
        // Even with a navigation-purpose dial to bank.example
        // recorded, the tab's recorded target is evil.example
        // and the chain never anchored on it, so the store
        // cannot land first-party (session fixation, review
        // round 1).
        evil.record_dial(
            TabId(1),
            "https",
            "bank.example",
            443,
            BrokerPurpose::Navigation,
        );
        evil.cookie_store(
            TabId(1),
            "https://bank.example/",
            &[
                "sid=chosen; Domain=bank.example; Path=/; Secure; SameSite=None; Partitioned"
                    .to_string(),
            ],
            false,
        )
        .await;
        let bank = cookie_policy("https://bank.example", Arc::clone(&cookies));
        let bank_target = Url::parse("https://bank.example/").unwrap();
        bank.grants.open(TabId(9), None, Some(&bank_target));
        assert_eq!(
            bank.cookie_query(TabId(9), "https://bank.example/", true, true, true, false)
                .await,
            "",
            "planted cookie must not be first-party for bank.example"
        );
        // It landed partitioned under the evil.example top
        // site, where only cross-site subresource sends see it.
        assert!(evil
            .cookie_query(TabId(1), "https://bank.example/", false, true, true, false)
            .await
            .contains("sid=chosen"));
        // A store for the recorded navigation target does land
        // first-party.
        evil.grants.open(TabId(2), None, Some(&bank_target));
        evil.record_dial(
            TabId(2),
            "https",
            "bank.example",
            443,
            BrokerPurpose::Navigation,
        );
        evil.cookie_store(
            TabId(2),
            "https://bank.example/",
            &["legit=1; Domain=bank.example; Path=/".to_string()],
            false,
        )
        .await;
        let header = bank
            .cookie_query(TabId(9), "https://bank.example/", true, true, true, false)
            .await;
        assert!(header.contains("legit=1"), "target store landed: {header}");
        assert!(!header.contains("sid=chosen"), "partition kept apart");
    }

    #[tokio::test]
    async fn a_dialled_second_site_gets_no_first_party_rights() {
        // Review round 3's required test: a renderer for
        // site A dials A, then dials B with Navigation
        // purpose (a fabricated "redirect hop" is
        // indistinguishable from a real one). B's top-level
        // query must return nothing and B's store must not
        // land first-party.
        let cookies: Arc<dyn CookieStore> = Arc::new(spiral_network::LocalCookieStore::new(
            spiral_network::CookieJar::new(),
        ));
        let bank = cookie_policy("https://bank.example", Arc::clone(&cookies));
        store_first_party(&bank, "https://evil.example/", "ev=1; Path=/").await;
        let target = Url::parse("https://bank.example/out").unwrap();
        bank.grants.open(TabId(1), None, Some(&target));
        bank.record_dial(
            TabId(1),
            "https",
            "bank.example",
            443,
            BrokerPurpose::Navigation,
        );
        bank.record_dial(
            TabId(1),
            "https",
            "evil.example",
            443,
            BrokerPurpose::Navigation,
        );
        assert_eq!(
            bank.cookie_query(TabId(1), "https://evil.example/", true, true, true, false)
                .await,
            ""
        );
        bank.cookie_store(
            TabId(1),
            "https://evil.example/",
            &["hop=1; Path=/; Secure; SameSite=None; Partitioned".to_string()],
            false,
        )
        .await;
        let evil = cookie_policy("https://evil.example", Arc::clone(&cookies));
        let evil_target = Url::parse("https://evil.example/").unwrap();
        evil.grants.open(TabId(9), None, Some(&evil_target));
        let evil_header = evil
            .cookie_query(TabId(9), "https://evil.example/", true, true, true, false)
            .await;
        assert!(
            !evil_header.contains("hop=1"),
            "hop store must not be first-party for evil.example: {evil_header}"
        );
        // It landed partitioned under the current document
        // site (evil.example, the last anchored dial), where
        // a cross-site subresource send can see it.
        assert!(bank
            .cookie_query(TabId(1), "https://evil.example/", false, true, true, false)
            .await
            .contains("hop=1"));
    }

    #[tokio::test]
    async fn scheme_upgrade_hop_keeps_first_party_cookies() {
        let cookies: Arc<dyn CookieStore> = Arc::new(spiral_network::LocalCookieStore::new(
            spiral_network::CookieJar::new(),
        ));
        let http_bank = cookie_policy("http://bank.example", Arc::clone(&cookies));
        store_first_party(&http_bank, "https://bank.example/", "sid=upgraded; Path=/").await;
        let target = Url::parse("http://bank.example/start").unwrap();
        http_bank.grants.open(TabId(1), None, Some(&target));
        http_bank.record_dial(
            TabId(1),
            "http",
            "bank.example",
            80,
            BrokerPurpose::Navigation,
        );
        http_bank.record_dial(
            TabId(1),
            "https",
            "bank.example",
            443,
            BrokerPurpose::Navigation,
        );
        assert!(http_bank
            .cookie_query(TabId(1), "https://bank.example/", true, true, true, false)
            .await
            .contains("sid=upgraded"));
        // The reverse (https spawn claiming http) is not an
        // upgrade and gets nothing.
        let https_bank = cookie_policy("https://bank.example", Arc::clone(&cookies));
        store_first_party(&https_bank, "http://bank.example/", "plain=1; Path=/").await;
        let https_target = Url::parse("https://bank.example/").unwrap();
        https_bank.grants.open(TabId(2), None, Some(&https_target));
        assert_eq!(
            https_bank
                .cookie_query(TabId(2), "http://bank.example/", true, true, true, false)
                .await,
            ""
        );
    }

    #[tokio::test]
    async fn pooled_reuse_binds_to_any_earlier_dial() {
        let cookies: Arc<dyn CookieStore> = Arc::new(spiral_network::LocalCookieStore::new(
            spiral_network::CookieJar::new(),
        ));
        let app = cookie_policy("https://a.example", Arc::clone(&cookies));
        let target = Url::parse("https://a.example/").unwrap();
        app.grants.open(TabId(1), None, Some(&target));
        app.record_dial(
            TabId(1),
            "https",
            "a.example",
            443,
            BrokerPurpose::Navigation,
        );
        // An interleaved subresource dial must not strand
        // the next response on the pooled a.example
        // connection (round 2, keep-alive).
        app.record_dial(
            TabId(1),
            "https",
            "cdn.example",
            443,
            BrokerPurpose::Subresource,
        );
        app.cookie_store(
            TabId(1),
            "https://a.example/",
            &["pooled=1; Path=/".to_string()],
            false,
        )
        .await;
        assert!(app
            .cookie_query(TabId(1), "https://a.example/", true, true, true, false)
            .await
            .contains("pooled=1"));
        // An origin never dialled for this tab is refused
        // outright, not even partitioned.
        app.cookie_store(
            TabId(1),
            "https://never.example/",
            &["x=1; Domain=never.example; Path=/; Secure; SameSite=None; Partitioned".to_string()],
            false,
        )
        .await;
        assert_eq!(
            app.cookie_query(TabId(1), "https://never.example/", false, true, true, false)
                .await,
            ""
        );
    }

    #[tokio::test]
    async fn renderer_claims_only_narrow_never_widen() {
        // Round 4: the client's SameSite/partitioned
        // claims are ANDed with (never substituted for)
        // the broker's records. An honest client showing
        // a cross-site-redirected document computes a
        // partitioned, cross-site verdict for the origin;
        // that claim must veto the spawn-site first-party
        // answer the records alone would give.
        let cookies: Arc<dyn CookieStore> = Arc::new(spiral_network::LocalCookieStore::new(
            spiral_network::CookieJar::new(),
        ));
        let bank = cookie_policy("https://bank.example", Arc::clone(&cookies));
        store_first_party(
            &bank,
            "https://bank.example/",
            "sid=s; Path=/; SameSite=Strict",
        )
        .await;
        let target = Url::parse("https://bank.example/").unwrap();
        bank.grants.open(TabId(1), None, Some(&target));
        bank.record_dial(
            TabId(1),
            "https",
            "bank.example",
            443,
            BrokerPurpose::Navigation,
        );
        // Partitioned claim vetoes first-party outright.
        assert_eq!(
            bank.cookie_query(TabId(1), "https://bank.example/", false, true, false, true)
                .await,
            ""
        );
        // A cross-site client verdict alone withholds Strict.
        assert_eq!(
            bank.cookie_query(TabId(1), "https://bank.example/", false, true, false, false)
                .await,
            ""
        );
        // Honest same-site claims send it.
        assert!(bank
            .cookie_query(TabId(1), "https://bank.example/", false, true, true, false)
            .await
            .contains("sid=s"));
        // And a partitioned store claim cannot plant
        // first-party even at the spawn site.
        bank.cookie_store(
            TabId(1),
            "https://bank.example/",
            &["planted=1; Path=/; Secure; SameSite=None; Partitioned".to_string()],
            true,
        )
        .await;
        let header = bank
            .cookie_query(TabId(1), "https://bank.example/", true, true, true, false)
            .await;
        assert!(
            header.contains("sid=s"),
            "honest cookie still sent: {header}"
        );
        assert!(
            !header.contains("planted="),
            "partitioned plant kept out: {header}"
        );
    }

    #[test]
    fn tokens_are_fresh_and_compared_exactly() {
        let a = new_token().unwrap();
        let b = new_token().unwrap();
        assert_eq!(a.len(), TOKEN_BYTES * 2);
        assert_ne!(a, b);
        assert!(token_matches(&a, &a.clone()));
        assert!(!token_matches(&a, &b));
        assert!(!token_matches(&a, &a[1..]));
    }

    #[tokio::test]
    async fn revoke_keeps_dialled_endpoints_until_clear_dials() {
        let cookies: Arc<dyn CookieStore> = Arc::new(spiral_network::LocalCookieStore::new(
            spiral_network::CookieJar::new(),
        ));
        let app = cookie_policy("https://a.example", Arc::clone(&cookies));
        let target = Url::parse("https://a.example/").unwrap();
        app.grants.open(TabId(1), None, Some(&target));
        app.record_dial(
            TabId(1),
            "https",
            "a.example",
            443,
            BrokerPurpose::Navigation,
        );
        app.grants.revoke(TabId(1));
        assert!(!app.grants.serves(TabId(1)));
        // Returning to the same renderer re-opens the tab and
        // still binds pooled-connection cookie stores.
        app.grants.open(TabId(1), None, Some(&target));
        app.cookie_store(
            TabId(1),
            "https://a.example/",
            &["back=1; Path=/".to_string()],
            false,
        )
        .await;
        assert!(app
            .cookie_query(TabId(1), "https://a.example/", true, true, true, false)
            .await
            .contains("back=1"));
        app.grants.clear_dials(TabId(1));
        assert!(app.dials_for(TabId(1)).dialled.is_empty());
    }

    /// Resolves every name to loopback, like the integration suite.
    #[derive(Clone)]
    struct Loopback;

    impl Resolver for Loopback {
        async fn resolve(&self, _domain: &str) -> Result<Vec<std::net::IpAddr>> {
            Ok(vec![std::net::IpAddr::from([127, 0, 0, 1])])
        }
    }

    #[cfg(any(unix, windows))]
    fn channel_pair() -> (HandoffChannel, HandoffChannel) {
        #[cfg(unix)]
        {
            let (a, b) = tokio::net::UnixStream::pair().expect("unix pair");
            (HandoffChannel::new(a), HandoffChannel::new(b))
        }
        #[cfg(windows)]
        {
            let (a, b) = tokio::io::duplex(64 * 1024);
            (
                HandoffChannel::new(a, Some(std::process::id())),
                HandoffChannel::new(b, None),
            )
        }
    }

    /// M3-36: while the user decides a prompt, the waiting connect
    /// records the time so the client's request timeout excludes
    /// it (no other test in this binary drives a brokered connect,
    /// so the process-wide record only this test moves).
    #[tokio::test]
    #[cfg(any(unix, windows))]
    async fn a_permission_wait_is_recorded_for_the_request_timeout() {
        use crate::local_network::PromptAnswer;

        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("bind");
        let port = listener.local_addr().expect("addr").port();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                drop(stream);
            }
        });
        let policy = BrokerPolicy {
            grants: NavigationGrants::default(),
            initiator: Initiator::new("https://app.example:443"),
            local_network: LocalNetworkAccess::interactive(None),
            cookies: Arc::new(spiral_network::LocalCookieStore::new(
                spiral_network::CookieJar::new(),
            )),
            site: Origin::parse("https://app.example"),
        };
        // A public document: loopback needs the user's permission.
        policy
            .initiator
            .record_navigation("app.example", 443, "93.184.216.34".parse().unwrap());
        policy.grants.open(TabId(1), None, None);
        policy.grants.complete(TabId(1));
        let token = new_token().unwrap();
        let (browser, renderer) = channel_pair();
        let served = {
            let (policy, token) = (policy.clone(), token.clone());
            tokio::spawn(async move {
                serve_broker(browser, &token, policy, DirectConnector::new(Loopback)).await
            })
        };
        let client = BrokerClient::hello(renderer, &token).await.unwrap();
        let connector = BrokeredConnector::new(Arc::clone(&client), TabId(1));
        let request = ConnectRequest {
            host: "fixture.test".to_string(),
            port,
            scheme: "https".to_string(),
            purpose: ConnectPurpose::Fetch { top_level: false },
        };

        let before = spiral_network::permission_wait_recorded();
        let asking = tokio::spawn(async move { connector.connect(&request).await });
        let prompt = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(prompt) = policy.local_network.current_prompt() {
                    return prompt;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the user is asked");
        // The user thinks for a few retry cycles, then allows.
        tokio::time::sleep(Duration::from_millis(600)).await;
        policy.local_network.answer(&prompt, PromptAnswer::Allow);
        asking.await.unwrap().expect("allowed connect dials");
        let waited = spiral_network::permission_wait_recorded() - before;
        assert!(
            waited >= Duration::from_millis(500),
            "the deciding time was recorded: {waited:?}"
        );
        served.abort();
    }
}
