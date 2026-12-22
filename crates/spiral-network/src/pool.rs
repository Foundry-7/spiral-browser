//! Connection pooling and the unified request body.
//!
//! hyper's `SendRequest` is connection-shaped: one pooled sender
//! serves sequential requests on the same origin. The pool here
//! is deliberately small — a map from origin to a bounded stack
//! of idle senders — because the client drives checkout/checkin
//! explicitly around each exchange, including the
//! stale-connection retry. Senders whose connection the server
//! has already closed are discarded on checkout *and* checkin
//! (`is_closed`), never handed out twice.
//!
//! M3-07: a pooled sender is either HTTP/1.1 or HTTP/2
//! ([`Sender`]), chosen at dial time by TLS ALPN negotiation.
//! Both hyper senders return `Response<Incoming>`, so the
//! exchange path above the sender is version-agnostic; an
//! HTTP/2 sender additionally multiplexes, but the pool only
//! needs clone-free reuse semantics it already has.
//!
//! [`RequestBody`] is the one body type every pooled sender is
//! specialised over: a queue of byte chunks with an exact size
//! hint. Buffered requests are a one-chunk body; streamed
//! uploads are a multi-chunk body built by the caller. Keeping
//! the chunk list owned (rather than a live stream) is what
//! makes 307/308 redirect replay and stale-connection retry
//! possible: the body can be rebuilt identically per attempt.

use std::collections::{HashMap, VecDeque};
use std::pin::Pin;
use std::task::{Context, Poll};

use hyper::body::{Body, Bytes, Frame, Incoming, SizeHint};
use hyper::client::conn::{http1, http2};
use hyper::{Request, Response};

/// Default idle senders kept per origin.
pub const DEFAULT_MAX_IDLE_PER_ORIGIN: usize = 4;

/// A request body made of owned chunks, replayable per attempt.
#[derive(Debug, Clone)]
pub struct RequestBody {
    chunks: VecDeque<Bytes>,
    total_len: u64,
}

impl RequestBody {
    /// A body from `chunks` (an empty slice-list is an empty body).
    #[must_use]
    pub fn new(chunks: Vec<Bytes>) -> Self {
        let total_len = chunks.iter().map(|c| c.len() as u64).sum();
        Self {
            chunks: chunks.into(),
            total_len,
        }
    }

    /// A one-chunk body over `bytes`.
    #[must_use]
    pub fn from_bytes(bytes: impl Into<Bytes>) -> Self {
        Self::new(vec![bytes.into()])
    }

    /// Total body length in bytes.
    #[must_use]
    pub fn len(&self) -> u64 {
        self.total_len
    }

    /// Whether the body is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.total_len == 0
    }
}

impl Body for RequestBody {
    type Data = Bytes;
    type Error = std::io::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        // Empty chunks are skipped: they carry no bytes and an
        // empty data frame would only confuse the peer.
        while let Some(chunk) = self.chunks.pop_front() {
            if !chunk.is_empty() {
                return Poll::Ready(Some(Ok(Frame::data(chunk))));
            }
        }
        Poll::Ready(None)
    }

    fn is_end_stream(&self) -> bool {
        self.chunks.iter().all(|c| c.is_empty())
    }

    fn size_hint(&self) -> SizeHint {
        let remaining: u64 = self.chunks.iter().map(|c| c.len() as u64).sum();
        SizeHint::with_exact(remaining)
    }
}

/// A pooled connection sender specialised over [`RequestBody`]:
/// HTTP/1.1 or HTTP/2, as negotiated when the connection was
/// dialled (M3-07). Both variants send the same request type
/// and yield `Response<Incoming>`.
pub enum Sender {
    /// An HTTP/1.1 connection.
    Http1(http1::SendRequest<RequestBody>),
    /// An HTTP/2 connection (multiplexing).
    Http2(http2::SendRequest<RequestBody>),
}

impl Sender {
    /// Whether this sender is an HTTP/2 connection. The request
    /// builder keys the request `Version` off this: hyper's
    /// HTTP/2 dispatch serialises `:method`/`:path` pseudo-
    /// headers from a version-2 request.
    #[must_use]
    pub fn is_http2(&self) -> bool {
        matches!(self, Self::Http2(_))
    }

    /// Whether the connection side has closed (a pooled sender
    /// in this state is discarded, never handed out).
    #[must_use]
    pub fn is_closed(&self) -> bool {
        match self {
            Self::Http1(sender) => sender.is_closed(),
            Self::Http2(sender) => sender.is_closed(),
        }
    }

    /// Send one request over this connection.
    ///
    /// # Errors
    ///
    /// Returns hyper's error when the connection is not ready
    /// or the exchange fails; the caller applies its stale-
    /// connection retry policy.
    pub async fn send_request(
        &mut self,
        request: Request<RequestBody>,
    ) -> hyper::Result<Response<Incoming>> {
        match self {
            Self::Http1(sender) => sender.send_request(request).await,
            Self::Http2(sender) => sender.send_request(request).await,
        }
    }
}

/// The origin a pooled connection belongs to: scheme + host +
/// effective port. Hosts are normalised (lowercased, brackets
/// stripped) so `EXAMPLE.com` and `example.com` share a pool.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PoolKey {
    scheme: String,
    host: String,
    port: u16,
}

impl PoolKey {
    /// Build a pool key from dialling parts.
    #[must_use]
    pub fn new(scheme: &str, host: &str, port: u16) -> Self {
        let host = host
            .trim()
            .trim_start_matches('[')
            .trim_end_matches(']')
            .to_ascii_lowercase();
        Self {
            scheme: scheme.to_ascii_lowercase(),
            host,
            port,
        }
    }

    /// The scheme.
    #[must_use]
    pub fn scheme(&self) -> &str {
        &self.scheme
    }

    /// The normalised host.
    #[must_use]
    pub fn host(&self) -> &str {
        &self.host
    }

    /// The effective port.
    #[must_use]
    pub fn port(&self) -> u16 {
        self.port
    }
}

/// A bounded per-origin pool of idle senders (HTTP/1.1 or
/// HTTP/2, as dialled).
///
/// All methods are synchronous and lock-free of awaits (the
/// lock is never held across a network operation); poisoned
/// locks recover their contents rather than panicking the
/// client mid-request.
pub struct ConnectionPool {
    idle: std::sync::Mutex<HashMap<PoolKey, Vec<Sender>>>,
    max_idle_per_origin: usize,
}

impl ConnectionPool {
    /// A pool keeping [`DEFAULT_MAX_IDLE_PER_ORIGIN`] idle
    /// senders per origin.
    #[must_use]
    pub fn new() -> Self {
        Self::with_max_idle(DEFAULT_MAX_IDLE_PER_ORIGIN)
    }

    /// A pool keeping at most `max_idle_per_origin` idle senders
    /// per origin (`0` disables reuse; every exchange dials).
    #[must_use]
    pub fn with_max_idle(max_idle_per_origin: usize) -> Self {
        Self {
            idle: std::sync::Mutex::new(HashMap::new()),
            max_idle_per_origin,
        }
    }

    /// Maximum idle senders kept per origin.
    #[must_use]
    pub fn max_idle_per_origin(&self) -> usize {
        self.max_idle_per_origin
    }

    /// Take an idle sender for `key`, discarding any whose
    /// connection the peer has already closed.
    #[must_use]
    pub fn checkout(&self, key: &PoolKey) -> Option<Sender> {
        let mut idle = self.lock();
        let stack = idle.get_mut(key)?;
        while let Some(sender) = stack.pop() {
            if !sender.is_closed() {
                return Some(sender);
            }
        }
        None
    }

    /// Return `sender` to the pool for `key` when it is still
    /// usable and the cap allows. Returns whether it pooled.
    pub fn checkin(&self, key: PoolKey, sender: Sender) -> bool {
        if self.max_idle_per_origin == 0 || sender.is_closed() {
            return false;
        }
        let mut idle = self.lock();
        let stack = idle.entry(key).or_default();
        if stack.len() >= self.max_idle_per_origin {
            return false;
        }
        stack.push(sender);
        true
    }

    /// How many idle senders are pooled for `key`.
    #[must_use]
    pub fn idle_count(&self, key: &PoolKey) -> usize {
        self.lock().get(key).map_or(0, Vec::len)
    }

    /// Drop every pooled sender (all origins).
    pub fn clear(&self) {
        self.lock().clear();
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<PoolKey, Vec<Sender>>> {
        self.idle
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl Default for ConnectionPool {
    fn default() -> Self {
        Self::new()
    }
}

/// Drive one `poll_frame` step (test helper kept crate-private
/// via the colocated tests below).
#[cfg(test)]
fn poll_once(body: &mut RequestBody) -> Option<Bytes> {
    use std::task::Waker;
    let waker = Waker::noop();
    let mut cx = Context::from_waker(waker);
    match Pin::new(body).poll_frame(&mut cx) {
        Poll::Ready(Some(Ok(frame))) => frame.into_data().ok(),
        Poll::Ready(None) => None,
        Poll::Ready(Some(Err(e))) => panic!("infallible body errored: {e}"),
        Poll::Pending => panic!("owned-chunk body must never pend"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use http_body_util::BodyExt as _;

    #[test]
    fn pool_key_normalises_host_and_scheme() {
        let a = PoolKey::new("HTTPS", "EXAMPLE.com", 443);
        let b = PoolKey::new("https", "example.com", 443);
        assert_eq!(a, b);
        assert_eq!(a.scheme(), "https");
        assert_eq!(a.host(), "example.com");
        assert_eq!(a.port(), 443);
        let v6 = PoolKey::new("http", "[::1]", 8080);
        assert_eq!(v6.host(), "::1");
        assert_ne!(a, PoolKey::new("https", "example.com", 8443));
    }

    #[test]
    fn empty_pool_checkout_and_counts() {
        let pool = ConnectionPool::new();
        let key = PoolKey::new("http", "127.0.0.1", 80);
        assert_eq!(pool.max_idle_per_origin(), DEFAULT_MAX_IDLE_PER_ORIGIN);
        assert!(pool.checkout(&key).is_none());
        assert_eq!(pool.idle_count(&key), 0);
        pool.clear();
        assert_eq!(pool.idle_count(&key), 0);

        let disabled = ConnectionPool::with_max_idle(0);
        assert_eq!(disabled.max_idle_per_origin(), 0);
        assert!(disabled.checkout(&key).is_none());
    }

    #[test]
    fn request_body_frames_in_order_then_ends() {
        let mut body =
            RequestBody::new(vec![Bytes::from_static(b"ab"), Bytes::from_static(b"cde")]);
        assert_eq!(body.len(), 5);
        assert!(!body.is_empty());
        assert!(!body.is_end_stream());
        assert_eq!(poll_once(&mut body), Some(Bytes::from_static(b"ab")));
        assert_eq!(poll_once(&mut body), Some(Bytes::from_static(b"cde")));
        assert!(body.is_end_stream());
        assert_eq!(poll_once(&mut body), None);
    }

    #[test]
    fn request_body_empty_is_end_stream() {
        let body = RequestBody::from_bytes(Bytes::new());
        assert!(body.is_empty());
        assert!(body.is_end_stream());
        assert_eq!(body.size_hint().exact(), Some(0));
    }

    #[test]
    fn request_body_collects_via_body_ext() {
        // The hyper-facing contract: the body streams itself
        // correctly through BodyExt::collect.
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let collected = runtime
            .block_on(async {
                RequestBody::from_bytes(Bytes::from_static(b"hello"))
                    .collect()
                    .await
            })
            .expect("collect");
        assert_eq!(collected.to_bytes().as_ref(), b"hello");
    }
}
