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
use spiral_core::{BrokerFailure, BrokerPurpose, BrokerReply, BrokerRequest, Error, Result, TabId};
use spiral_ipc::broker::{decode_reply, decode_request, encode_reply, encode_request};
use spiral_net::Resolver;
use spiral_network::{
    ConnectError, ConnectErrorKind, ConnectFuture, ConnectPurpose, ConnectRequest, Connector,
    DirectConnector, DEFAULT_MAX_REDIRECTS,
};
use spiral_socket_handoff::HandoffChannel;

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
pub struct NavigationGrants(Arc<Mutex<GrantState>>);

#[derive(Debug, Default)]
struct GrantState {
    in_flight: HashMap<TabId, Grant>,
    /// Tabs this renderer serves: navigated here and not revoked.
    tabs: HashSet<TabId>,
}

impl NavigationGrants {
    fn state(&self) -> std::sync::MutexGuard<'_, GrantState> {
        // Poisoning only means another thread panicked while
        // holding it; the data is plain counters.
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The host sent a navigation for `tab_id`: one more in flight,
    /// with its own [`NAVIGATION_CONNECT_BUDGET`].
    pub fn open(&self, tab_id: TabId) {
        let mut state = self.state();
        state.tabs.insert(tab_id);
        let grant = state.in_flight.entry(tab_id).or_insert(Grant {
            pending: 0,
            left: 0,
        });
        grant.pending = grant.pending.saturating_add(1);
        grant.left = grant.left.saturating_add(NAVIGATION_CONNECT_BUDGET);
    }

    /// One of `tab_id`'s navigations completed. The budget left
    /// never exceeds what the remaining navigations were granted.
    pub fn complete(&self, tab_id: TabId) {
        let map = &mut self.state().in_flight;
        if let Some(grant) = map.get_mut(&tab_id) {
            grant.pending = grant.pending.saturating_sub(1);
            if grant.pending == 0 {
                map.remove(&tab_id);
            } else {
                grant.left = grant.left.min(grant.pending * NAVIGATION_CONNECT_BUDGET);
            }
        }
    }

    /// The tab closed or left for another renderer: it may no longer
    /// connect through this one.
    pub fn revoke(&self, tab_id: TabId) {
        let mut state = self.state();
        state.in_flight.remove(&tab_id);
        state.tabs.remove(&tab_id);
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

/// What one renderer's connects are decided on.
#[derive(Clone)]
pub struct BrokerPolicy {
    /// Navigations it may dial for.
    pub grants: NavigationGrants,
    /// What the browser knows about its documents.
    pub initiator: Initiator,
    /// The profile's Local Network Access permissions.
    pub local_network: LocalNetworkAccess,
}

impl BrokerPolicy {
    /// Decide and, if allowed, dial one connect.
    async fn connect<R: Resolver>(
        &self,
        direct: &DirectConnector<R>,
        tab_id: TabId,
        host: &str,
        port: u16,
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
        if purpose == BrokerPurpose::Navigation {
            let peer = stream
                .peer_addr()
                .map_err(|e| (BrokerFailure::Other, format!("peer address: {e}")))?;
            self.initiator.record_navigation(host, port, peer.ip());
        }
        Ok(stream)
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
        let BrokerRequest::Connect {
            id,
            tab_id,
            host,
            port,
            purpose,
        } = decode_request(&frame.payload)?
        else {
            return Err(ipc("recv", "second hello"));
        };
        let connected = policy
            .connect(&direct, tab_id, &host, port, purpose)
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
                    warn!("broker: tab {tab_id} {host}:{port} {purpose:?} {kind:?}: {message}");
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
    /// as long as the user does.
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
        loop {
            let (client, host, port) = (Arc::clone(self), request.host.clone(), request.port);
            // Its own task: a caller that gives up mid-exchange must
            // not leave a half-read reply for the next request.
            let exchange =
                tokio::spawn(async move { client.exchange(tab_id, host, port, purpose).await });
            match exchange
                .await
                .map_err(|e| other(ipc("exchange", e)))?
                .map_err(other)?
            {
                Ok(stream) => return Ok(stream),
                Err((BrokerFailure::PermissionPending, _)) => {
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
        purpose: BrokerPurpose,
    ) -> Result<std::result::Result<tokio::net::TcpStream, (BrokerFailure, String)>> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let payload = encode_request(&BrokerRequest::Connect {
            id,
            tab_id,
            host,
            port,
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
        grants.open(TabId(1));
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
        grants.open(TabId(1));
        grants.open(TabId(1));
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
        grants.open(TabId(1));
        grants.open(TabId(1));
        grants.revoke(TabId(1));
        assert!(!grants.spend(TabId(1)));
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
}
