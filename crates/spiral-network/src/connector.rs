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
use std::time::Duration;

use spiral_core::Resolver;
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

    /// Dial `addresses` in order on `port`; the first that accepts
    /// wins, else the last error is returned.
    ///
    /// # Errors
    ///
    /// The last address's failure, classified.
    pub async fn dial_first(
        &self,
        addresses: &[IpAddr],
        port: u16,
    ) -> std::result::Result<TcpStream, ConnectError> {
        let mut last: Option<ConnectError> = None;
        for ip in addresses {
            let addr = SocketAddr::new(*ip, port);
            match timeout(self.connect_timeout, TcpStream::connect(addr)).await {
                Ok(Ok(stream)) => return Ok(stream),
                Ok(Err(e)) => last = Some(ConnectError::from_io(addr, &e)),
                Err(_) => {
                    last = Some(ConnectError::new(
                        ConnectErrorKind::TimedOut,
                        format!("connect to {addr} timed out"),
                    ));
                }
            }
        }
        Err(last.unwrap_or_else(|| {
            ConnectError::new(ConnectErrorKind::Dns, "no addresses to dial".to_string())
        }))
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
