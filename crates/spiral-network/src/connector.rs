//! The connect seam (M3-34, ADR 0039): how a [`crate::Client`]
//! obtains a connected TCP stream.
//!
//! By default the client resolves and dials itself (the historical
//! path, unchanged). With a [`Connector`] installed the client asks
//! it for a connected stream instead and keeps everything above TCP
//! — TLS, HTTP, pooling, WebSockets — as before. The sandboxed
//! renderer installs a connector backed by the browser's socket
//! broker; the broker itself dials with [`DirectConnector`], which
//! resolves, applies the egress policy to the resolved set, and
//! connects to the first address that accepts.

use std::fmt;
use std::future::Future;
use std::net::{IpAddr, SocketAddr};
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use spiral_core::{LoadFailure, Resolver};
use spiral_net::egress_policy::EgressPolicy;
use tokio::net::TcpStream;
use tokio::time::timeout;

/// What a connection is for. The broker's policy differs by purpose
/// (ADR 0039): navigations may reach any address space, other
/// fetches are subject to Local Network Access.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectPurpose {
    /// An HTTP(S) fetch; `top_level` for a top-level navigation.
    Fetch {
        /// The fetch is a top-level navigation.
        top_level: bool,
    },
    /// A WebSocket dial.
    WebSocket,
}

/// One connection request: the host as the URL names it (domain or
/// IP literal) and the port.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectRequest {
    /// Host from the URL (domain, IPv4 literal, or IPv6 literal).
    pub host: String,
    /// Destination port.
    pub port: u16,
    /// The URL scheme (`http`/`https`/`ws`/`wss`): a connector
    /// that brokers the dial (the renderer's) forwards it so
    /// the browser can record the dialled origin.
    pub scheme: String,
    /// What the connection is for.
    pub purpose: ConnectPurpose,
}

/// Why a connection could not be made. Kinds survive the broker
/// round trip so error pages and retries can tell them apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectErrorKind {
    /// Name resolution failed or returned nothing.
    Dns,
    /// Policy refused the destination.
    Denied,
    /// Local Network Access refused it: the document may not reach
    /// a more private network.
    LocalNetworkAccess,
    /// Every address actively refused the connection.
    Refused,
    /// The connect did not complete in time.
    TimedOut,
    /// No route to the host or network.
    Unreachable,
    /// Anything else, including a broker failure.
    Other,
}

/// A failed [`Connector::connect`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectError {
    /// Failure class.
    pub kind: ConnectErrorKind,
    /// Human-readable detail.
    pub message: String,
}

impl ConnectError {
    /// Build an error of `kind` with `message`.
    pub fn new(kind: ConnectErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }

    /// Classify an I/O error from `connect` to `addr`.
    fn from_io(addr: SocketAddr, error: &std::io::Error) -> Self {
        use std::io::ErrorKind as K;
        let kind = match error.kind() {
            K::ConnectionRefused => ConnectErrorKind::Refused,
            K::TimedOut => ConnectErrorKind::TimedOut,
            K::HostUnreachable | K::NetworkUnreachable | K::AddrNotAvailable => {
                ConnectErrorKind::Unreachable
            }
            _ => ConnectErrorKind::Other,
        };
        Self::new(kind, format!("connect to {addr} failed: {error}"))
    }
}

impl ConnectError {
    /// This failure as an error of loading from `host`.
    pub(crate) fn into_load_error(self, host: &str) -> spiral_core::Error {
        let cause = match self.kind {
            ConnectErrorKind::Dns => LoadFailure::NameNotFound,
            ConnectErrorKind::Denied | ConnectErrorKind::LocalNetworkAccess => LoadFailure::Blocked,
            ConnectErrorKind::Refused => LoadFailure::Refused,
            ConnectErrorKind::TimedOut => LoadFailure::TimedOut,
            ConnectErrorKind::Unreachable => LoadFailure::Unreachable,
            ConnectErrorKind::Other => LoadFailure::Interrupted,
        };
        spiral_core::Error::Load {
            cause,
            host: host.to_string(),
            detail: self.message,
        }
    }
}

impl fmt::Display for ConnectError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ConnectError {}

/// Boxed future returned by [`Connector::connect`].
pub type ConnectFuture<'a> =
    Pin<Box<dyn Future<Output = std::result::Result<TcpStream, ConnectError>> + Send + 'a>>;

/// Supplies connected TCP streams to a [`crate::Client`].
pub trait Connector: Send + Sync {
    /// Connect to `request.host:request.port`.
    fn connect<'a>(&'a self, request: &'a ConnectRequest) -> ConnectFuture<'a>;
}

/// Resolve, egress-check and dial in this process. Used by the
/// browser's socket broker (ADR 0039), and usable anywhere a
/// [`Connector`] is wanted with today's direct behaviour.
pub struct DirectConnector<R: Resolver> {
    resolver: R,
    egress_policy: Option<EgressPolicy>,
    connect_timeout: Duration,
}

impl<R: Resolver> DirectConnector<R> {
    /// A connector over `resolver` with no egress policy and the
    /// client's 10s connect timeout.
    pub fn new(resolver: R) -> Self {
        Self {
            resolver,
            egress_policy: None,
            connect_timeout: crate::REQUEST_TIMEOUT,
        }
    }

    /// Install (or remove) an egress policy, applied to every
    /// resolved address set before any dial.
    #[must_use]
    pub fn with_egress_policy(mut self, policy: Option<EgressPolicy>) -> Self {
        self.egress_policy = policy;
        self
    }

    /// Override the per-address connect timeout.
    #[must_use]
    pub fn with_connect_timeout(mut self, connect_timeout: Duration) -> Self {
        self.connect_timeout = connect_timeout;
        self
    }

    /// Resolve `host` and egress-check the whole set: one denied
    /// address refuses the request (a rebinding answer cannot slip
    /// a private address in beside a public one).
    ///
    /// # Errors
    ///
    /// [`ConnectErrorKind::Dns`] when resolution fails or is empty,
    /// [`ConnectErrorKind::Denied`] when the egress policy refuses.
    pub async fn resolve(&self, host: &str) -> std::result::Result<Vec<IpAddr>, ConnectError> {
        let addresses = self.resolver.resolve(host).await.map_err(|e| {
            ConnectError::new(
                ConnectErrorKind::Dns,
                format!("resolving {host} failed: {e}"),
            )
        })?;
        if addresses.is_empty() {
            return Err(ConnectError::new(
                ConnectErrorKind::Dns,
                format!("Resolver returned no addresses for {host}"),
            ));
        }
        if let Some(policy) = &self.egress_policy {
            policy
                .check_addresses(host, &addresses)
                .map_err(|deny| ConnectError::new(ConnectErrorKind::Denied, deny.to_string()))?;
        }
        Ok(addresses)
    }

    /// Dial `addresses` on `port` with address-family racing
    /// (M3-07): attempts start staggered by
    /// [`ADDRESS_RACE_STAGGER`] (a fast failure starts the next
    /// attempt immediately), and the first connection to
    /// establish wins. An unreachable first address — the
    /// measured M3-06 failure, where a dead IPv6 address ate
    /// the whole request timeout before IPv4 was tried — no
    /// longer serialises the request behind its timeout.
    ///
    /// # Errors
    ///
    /// The last recorded attempt failure, classified, when no
    /// address connects.
    pub async fn dial_first(
        &self,
        addresses: &[IpAddr],
        port: u16,
    ) -> std::result::Result<TcpStream, ConnectError> {
        if addresses.is_empty() {
            return Err(ConnectError::new(
                ConnectErrorKind::Dns,
                "no addresses to dial".to_string(),
            ));
        }
        match race_tcp_connect(addresses, port, self.connect_timeout, ADDRESS_RACE_STAGGER).await {
            Ok(stream) => Ok(stream),
            Err(failure) => Err(failure.into()),
        }
    }
}

impl<R: Resolver> Connector for DirectConnector<R> {
    fn connect<'a>(&'a self, request: &'a ConnectRequest) -> ConnectFuture<'a> {
        Box::pin(async move {
            let addresses = self.resolve(&request.host).await?;
            self.dial_first(&addresses, request.port).await
        })
    }
}

/// Stagger between starting successive address attempts when
/// racing (M3-07): RFC 8305 §4 recommends 250 ms. A failed
/// attempt starts the next one immediately regardless.
pub(crate) const ADDRESS_RACE_STAGGER: Duration = Duration::from_millis(250);

/// Why one raced connect attempt failed.
#[derive(Debug)]
pub(crate) enum AttemptError {
    /// The connect returned an I/O error.
    Io(std::io::Error),
    /// The attempt exceeded its per-attempt timeout.
    TimedOut,
}

/// The last recorded failure of a [`race_tcp_connect`] call.
#[derive(Debug)]
pub(crate) struct RaceFailure {
    /// The address that failed last.
    pub addr: SocketAddr,
    /// How it failed.
    pub error: AttemptError,
}

impl From<RaceFailure> for ConnectError {
    fn from(failure: RaceFailure) -> Self {
        match &failure.error {
            AttemptError::Io(error) => Self::from_io(failure.addr, error),
            AttemptError::TimedOut => Self::new(ConnectErrorKind::TimedOut, failure.to_string()),
        }
    }
}

impl fmt::Display for RaceFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.error {
            AttemptError::Io(error) => write!(f, "connect to {} failed: {error}", self.addr),
            AttemptError::TimedOut => write!(f, "connect to {} timed out", self.addr),
        }
    }
}

/// Race TCP connects to `addresses` on `port` (M3-07
/// address-family racing, a simplified RFC 8305 "Happy
/// Eyeballs"): the first attempt starts immediately, each
/// subsequent one starts after `stagger` or as soon as an
/// earlier attempt fails, and the first established
/// connection wins (losing attempts are dropped, which closes
/// their sockets). Attempts still in flight when a winner
/// emerges are cancelled with the future drop, never awaited.
///
/// Every attempt gets `per_attempt_timeout`; an attempt that
/// times out is a failure like any other and does not block
/// later addresses beyond the stagger.
///
/// # Errors
///
/// Returns the last recorded attempt failure when no address
/// connects. `addresses` must be non-empty (callers check and
/// produce their own empty-resolution error); an empty slice
/// yields a failure against an unspecified address rather than
/// panicking.
pub(crate) async fn race_tcp_connect(
    addresses: &[IpAddr],
    port: u16,
    per_attempt_timeout: Duration,
    stagger: Duration,
) -> std::result::Result<TcpStream, RaceFailure> {
    if addresses.is_empty() {
        return Err(RaceFailure {
            addr: SocketAddr::new(IpAddr::from([0, 0, 0, 0]), port),
            error: AttemptError::TimedOut,
        });
    }
    type AttemptFuture = Pin<
        Box<dyn Future<Output = (SocketAddr, std::result::Result<TcpStream, AttemptError>)> + Send>,
    >;
    let mut inflight: Vec<(SocketAddr, AttemptFuture)> = Vec::new();
    let mut next = 0usize;
    let mut last_err: Option<RaceFailure> = None;
    let mut last_start: Option<tokio::time::Instant> = None;
    let mut start_next_now = true;
    // Persistent stagger timer: a `Sleep` future dropped between
    // polls loses its waker registration with the timer wheel,
    // so the same future must live across polls until it fires.
    let mut stagger_sleep: Option<Pin<Box<tokio::time::Sleep>>> = None;

    std::future::poll_fn(|cx: &mut Context<'_>| loop {
        // Start any attempt that is due: the first immediately,
        // later ones on stagger expiry or after a fast failure.
        let due = next < addresses.len()
            && (start_next_now || last_start.is_some_and(|started| started.elapsed() >= stagger));
        if due {
            let addr = SocketAddr::new(addresses[next], port);
            next += 1;
            last_start = Some(tokio::time::Instant::now());
            start_next_now = false;
            stagger_sleep = None;
            let attempt = async move {
                match timeout(per_attempt_timeout, TcpStream::connect(addr)).await {
                    Ok(Ok(stream)) => (addr, Ok(stream)),
                    Ok(Err(error)) => (addr, Err(AttemptError::Io(error))),
                    Err(_) => (addr, Err(AttemptError::TimedOut)),
                }
            };
            inflight.push((addr, Box::pin(attempt)));
            continue;
        }

        // Poll in-flight attempts.
        let mut progressed = false;
        let mut index = 0;
        while index < inflight.len() {
            match inflight[index].1.as_mut().poll(cx) {
                Poll::Ready((_, Ok(stream))) => return Poll::Ready(Ok(stream)),
                Poll::Ready((_, Err(error))) => {
                    let addr = inflight.remove(index).0;
                    last_err = Some(RaceFailure { addr, error });
                    // A fast failure accelerates the next start.
                    start_next_now = true;
                    progressed = true;
                }
                Poll::Pending => index += 1,
            }
        }
        if progressed {
            continue;
        }

        if inflight.is_empty() && next >= addresses.len() {
            return Poll::Ready(Err(last_err.take().unwrap_or_else(|| RaceFailure {
                addr: SocketAddr::new(addresses[addresses.len() - 1], port),
                error: AttemptError::TimedOut,
            })));
        }

        // Wait for the stagger deadline so the waker fires when
        // the next attempt comes due even if in-flight attempts
        // stay pending.
        if next < addresses.len() {
            if stagger_sleep.is_none() {
                let remaining = last_start.map_or(Duration::ZERO, |started| {
                    stagger
                        .checked_sub(started.elapsed())
                        .unwrap_or(Duration::ZERO)
                });
                stagger_sleep = Some(Box::pin(tokio::time::sleep(remaining)));
            }
            if let Some(sleep) = stagger_sleep.as_mut() {
                if sleep.as_mut().poll(cx).is_ready() {
                    stagger_sleep = None;
                    start_next_now = true;
                    continue;
                }
            }
        }
        return Poll::Pending;
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::IpAddr;

    #[tokio::test]
    async fn race_skips_unreachable_first_address() {
        // A listening loopback peer behind an unreachable
        // documentation-range IPv6 first address: the race must
        // reach loopback by fast failure and/or stagger, not by
        // waiting out the first attempt's 5s timeout.
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .expect("bind loopback");
        let port = listener.local_addr().expect("addr").port();
        let addresses = vec![
            "2001:db8::1".parse::<IpAddr>().expect("v6 literal"),
            IpAddr::from([127, 0, 0, 1]),
        ];
        let started = std::time::Instant::now();
        let stream = race_tcp_connect(
            &addresses,
            port,
            Duration::from_secs(5),
            Duration::from_millis(50),
        )
        .await
        .expect("loopback attempt wins the race");
        assert_eq!(
            stream.peer_addr().expect("peer").ip(),
            IpAddr::from([127, 0, 0, 1])
        );
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "racing must not wait out the unreachable address timeout (took {:?})",
            started.elapsed()
        );
    }

    #[tokio::test]
    async fn race_single_address_and_all_refused() {
        // Bind then drop to obtain a refused port.
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("bind");
        let port = listener.local_addr().expect("addr").port();
        drop(listener);

        let failure = race_tcp_connect(
            &[IpAddr::from([127, 0, 0, 1])],
            port,
            Duration::from_secs(2),
            Duration::from_millis(50),
        )
        .await
        .expect_err("refused port must fail");
        assert_eq!(failure.addr.port(), port);
        // The failure kind is platform-dependent: Unix refuses
        // instantly (`Io`), Windows may drop the SYN and surface
        // the per-attempt timeout instead (seen on
        // `windows-latest`, PR #153). Either is a correct
        // refusal; only success would be wrong.

        // And a direct refused dial through DirectConnector is
        // classified Refused. The resolver is unused here
        // because dial_first takes pre-resolved addresses.
        struct NoResolver;
        impl Resolver for NoResolver {
            // Mirrors the trait's RPITIT shape, like every
            // other Resolver test double in the workspace.
            #[allow(clippy::manual_async_fn)]
            fn resolve(
                &self,
                _domain: &str,
            ) -> impl Future<Output = spiral_core::Result<Vec<IpAddr>>> + Send {
                async move { Ok(Vec::new()) }
            }
        }
        let connector = DirectConnector::new(NoResolver);
        let err = connector
            .dial_first(&[IpAddr::from([127, 0, 0, 1])], port)
            .await
            .expect_err("refused port must fail");
        assert!(
            matches!(
                err.kind,
                ConnectErrorKind::Refused | ConnectErrorKind::TimedOut
            ),
            "refused loopback must classify Refused (or TimedOut where \
             the platform drops the SYN), got {:?}",
            err.kind
        );
    }
}
