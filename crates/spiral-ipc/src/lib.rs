//! Spiral Browser — IPC Transport Layer
//!
//! Inter-process communication via Unix domain sockets (Linux/macOS)
//! or named pipes (Windows). Provides a transport-agnostic `IpcTransport`
//! trait, length-prefixed postcard framing, and platform-native backends.
//!
//! Framing (M2-13): `[payload_len: u32 LE][checksum: u32 LE][payload]`.
//! The checksum is FNV-1a-32 over the payload — a corruption check
//! for the stream, not authentication (the peer process is already
//! trusted to speak the protocol; a renderer that wanted to forge
//! a checksum could compute one). Lengths above
//! [`MAX_FRAME_LEN`] are refused before any payload bytes are read,
//! on every decode path.
//!
//! Backpressure: every transport's `send` awaits real capacity —
//! a bounded channel (`MockTransport`, capacity
//! [`MockTransport::pair`] documents) or the socket/pipe buffer —
//! and this crate never buffers unboundedly on the sender's
//! behalf. A caller that needs non-blocking admission control
//! bounds its own queue (see `spiral-browser`'s renderer host).

use std::future::Future;
use std::pin::Pin;

use log::debug;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use spiral_core::{Error, IPCMessage, Result};

// ---------------------------------------------------------------------------
// Framing: length-prefixed postcard (u32 LE header + payload)
// ---------------------------------------------------------------------------

/// Maximum payload bytes in one IPC frame (64 MiB). Frames above
/// this are refused on both encode and every decode path, before
/// the payload is read or allocated for.
pub const MAX_FRAME_LEN: usize = 64 * 1024 * 1024;

/// Bytes in a frame header: 4-byte little-endian payload length
/// plus 4-byte little-endian payload checksum.
pub const FRAME_HEADER_LEN: usize = 8;

/// FNV-1a-32 checksum of `payload` (offset basis `0x811c9dc5`,
/// prime `0x01000193`).
///
/// Deliberately a plain checksum, not a MAC: it detects stream
/// corruption and torn writes, which is the failure the framing
/// layer can actually attribute. Authenticating a peer is the
/// transport's job (same-user socket directory permissions), not
/// a checksum's.
fn frame_checksum(payload: &[u8]) -> u32 {
    let mut hash: u32 = 0x811c_9dc5;
    for &byte in payload {
        hash ^= u32::from(byte);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    hash
}

/// Serialise `msg` as a postcard payload (serde flavour: varint integers,
/// little-endian fixed-width floats).
fn encode_payload(msg: &IPCMessage) -> Result<Vec<u8>> {
    postcard::to_allocvec(msg).map_err(|e| Error::Serialization(e.to_string()))
}

/// Deserialise a postcard payload, rejecting trailing bytes inside the
/// declared frame length so corruption surfaces as an error.
fn decode_payload(payload: &[u8]) -> Result<IPCMessage> {
    let (msg, rest) =
        postcard::take_from_bytes(payload).map_err(|e| Error::Serialization(e.to_string()))?;
    if !rest.is_empty() {
        return Err(Error::Serialization(format!(
            "Trailing bytes after IPC payload: {} unconsumed",
            rest.len()
        )));
    }
    Ok(msg)
}

/// Socket broker payloads (M3-34, ADR 0039). The broker channel
/// carries [`spiral_core::BrokerRequest`] / [`spiral_core::BrokerReply`]
/// inside `spiral-socket-handoff` frames (which bound the length
/// and carry the socket); these encode and strictly decode the
/// payload with the same postcard flavour as [`IPCMessage`].
pub mod broker {
    use spiral_core::{BrokerReply, BrokerRequest, Error, Result};

    fn encode<T: serde::Serialize>(msg: &T) -> Result<Vec<u8>> {
        postcard::to_allocvec(msg).map_err(|e| Error::Serialization(e.to_string()))
    }

    fn decode<'a, T: serde::Deserialize<'a>>(payload: &'a [u8]) -> Result<T> {
        let (msg, rest) =
            postcard::take_from_bytes(payload).map_err(|e| Error::Serialization(e.to_string()))?;
        if !rest.is_empty() {
            return Err(Error::Serialization(format!(
                "Trailing bytes after broker payload: {} unconsumed",
                rest.len()
            )));
        }
        Ok(msg)
    }

    /// Encode a renderer → browser broker request.
    ///
    /// # Errors
    ///
    /// [`Error::Serialization`] if postcard fails.
    pub fn encode_request(msg: &BrokerRequest) -> Result<Vec<u8>> {
        encode(msg)
    }

    /// Decode a broker request, refusing trailing bytes.
    ///
    /// # Errors
    ///
    /// [`Error::Serialization`] for malformed payloads.
    pub fn decode_request(payload: &[u8]) -> Result<BrokerRequest> {
        decode(payload)
    }

    /// Encode a browser → renderer broker reply.
    ///
    /// # Errors
    ///
    /// [`Error::Serialization`] if postcard fails.
    pub fn encode_reply(msg: &BrokerReply) -> Result<Vec<u8>> {
        encode(msg)
    }

    /// Decode a broker reply, refusing trailing bytes.
    ///
    /// # Errors
    ///
    /// [`Error::Serialization`] for malformed payloads.
    pub fn decode_reply(payload: &[u8]) -> Result<BrokerReply> {
        decode(payload)
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use spiral_core::{BrokerPurpose, TabId};

        #[test]
        fn round_trip_and_strictness() {
            let request = BrokerRequest::Connect {
                id: 1,
                tab_id: TabId(2),
                host: "example.com".into(),
                port: 80,
                scheme: "http".into(),
                purpose: BrokerPurpose::Navigation,
            };
            let mut bytes = encode_request(&request).unwrap();
            assert_eq!(decode_request(&bytes).unwrap(), request);
            bytes.push(0);
            assert!(decode_request(&bytes).is_err(), "trailing bytes refused");
            let reply = BrokerReply::Connected { id: 1 };
            assert_eq!(decode_reply(&encode_reply(&reply).unwrap()).unwrap(), reply);
            assert!(decode_reply(&[0xff]).is_err());
        }
    }
}

/// Encode an `IPCMessage` into a length-prefixed, checksummed frame.
///
/// # Errors
///
/// Returns [`Error::Serialization`] when the payload exceeds
/// [`MAX_FRAME_LEN`].
pub fn encode_message(msg: &IPCMessage) -> Result<Vec<u8>> {
    let payload = encode_payload(msg)?;
    if payload.len() > MAX_FRAME_LEN {
        return Err(Error::Serialization(format!(
            "Payload too large: {} bytes (max {MAX_FRAME_LEN})",
            payload.len()
        )));
    }
    let len = u32::try_from(payload.len())
        .map_err(|e| Error::Serialization(format!("Payload too large: {e}")))?;
    let mut buf = Vec::with_capacity(FRAME_HEADER_LEN + payload.len());
    buf.extend_from_slice(&len.to_le_bytes());
    buf.extend_from_slice(&frame_checksum(&payload).to_le_bytes());
    buf.extend_from_slice(&payload);
    Ok(buf)
}

/// Decode a single `IPCMessage` from a length-prefixed, checksummed
/// frame.
///
/// Returns the decoded message and the total number of bytes consumed
/// (`FRAME_HEADER_LEN`-byte header + payload). The length cap and
/// the payload checksum are both verified here, so every caller of
/// this function gets the same refusals.
///
/// # Errors
///
/// - [`Error::Ipc`] for a short or incomplete frame, an over-cap
///   length, or a checksum mismatch;
/// - [`Error::Serialization`] for a payload that does not decode.
pub fn decode_message(data: &[u8]) -> Result<(IPCMessage, usize)> {
    if data.len() < FRAME_HEADER_LEN {
        return Err(Error::Ipc(format!(
            "Frame too short (< {FRAME_HEADER_LEN} bytes)"
        )));
    }
    let len = u32::from_le_bytes([data[0], data[1], data[2], data[3]]) as usize;
    if len > MAX_FRAME_LEN {
        return Err(Error::Ipc(format!(
            "Frame too large: {len} bytes (max {MAX_FRAME_LEN})"
        )));
    }
    if data.len() < FRAME_HEADER_LEN + len {
        return Err(Error::Ipc(format!(
            "Incomplete payload: expected {} bytes, got {}",
            len,
            data.len() - FRAME_HEADER_LEN,
        )));
    }
    let expected = u32::from_le_bytes([data[4], data[5], data[6], data[7]]);
    let payload = &data[FRAME_HEADER_LEN..FRAME_HEADER_LEN + len];
    let actual = frame_checksum(payload);
    if actual != expected {
        return Err(Error::Ipc(format!(
            "Frame checksum mismatch: header {expected:#010x}, computed {actual:#010x}"
        )));
    }
    let msg = decode_payload(payload)?;
    Ok((msg, FRAME_HEADER_LEN + len))
}

/// Read exactly `n` bytes from an async reader.
async fn read_exact<R: AsyncReadExt + Unpin>(reader: &mut R, n: usize) -> Result<Vec<u8>> {
    let mut buf = vec![0u8; n];
    reader
        .read_exact(&mut buf)
        .await
        .map_err(|e| Error::Ipc(format!("Read failed: {e}")))?;
    Ok(buf)
}

/// Read one complete frame from `reader`: header, length-cap check,
/// payload, checksum verification, decode. Shared by the Unix and
/// named-pipe transports so both enforce identical framing refusals
/// (a divergent copy is how a cap gets enforced on one platform
/// and forgotten on the other).
async fn read_frame<R: AsyncReadExt + Unpin>(reader: &mut R) -> Result<IPCMessage> {
    let header = read_exact(reader, FRAME_HEADER_LEN).await?;
    let len = u32::from_le_bytes([header[0], header[1], header[2], header[3]]) as usize;
    if len > MAX_FRAME_LEN {
        return Err(Error::Ipc(format!(
            "Frame too large: {len} bytes (max {MAX_FRAME_LEN})"
        )));
    }
    let expected = u32::from_le_bytes([header[4], header[5], header[6], header[7]]);
    let payload = read_exact(reader, len).await?;
    let actual = frame_checksum(&payload);
    if actual != expected {
        return Err(Error::Ipc(format!(
            "Frame checksum mismatch: header {expected:#010x}, computed {actual:#010x}"
        )));
    }
    decode_payload(&payload)
}

// ---------------------------------------------------------------------------
// IpcTransport trait
// ---------------------------------------------------------------------------

/// Transport-agnostic interface for sending and receiving `IPCMessage`s.
///
/// Implementations must handle length-prefixed framing internally so that
/// callers deal only with high-level messages.
pub trait IpcTransport: Send {
    fn send<'a>(
        &'a mut self,
        msg: &'a IPCMessage,
    ) -> Pin<Box<dyn Future<Output = Result<()>> + Send + 'a>>;

    fn recv(&mut self) -> Pin<Box<dyn Future<Output = Result<IPCMessage>> + Send + '_>>;

    fn close(&mut self) -> Pin<Box<dyn Future<Output = Result<()>> + Send + '_>>;
}

// ---------------------------------------------------------------------------
// Unix domain socket transport (Linux / macOS)
// ---------------------------------------------------------------------------

#[cfg(unix)]
pub mod unix {
    use super::*;
    use tokio::net::{UnixListener as TokioUnixListener, UnixStream};

    /// Listens on a Unix domain socket for incoming IPC connections.
    pub struct UnixListener {
        listener: TokioUnixListener,
        path: String,
    }

    impl UnixListener {
        /// Bind to `path`, removing any stale socket file first.
        pub fn bind(path: &str) -> Result<Self> {
            let _ = std::fs::remove_file(path);
            let listener = TokioUnixListener::bind(path)
                .map_err(|e| Error::Ipc(format!("Bind failed for {path}: {e}")))?;
            debug!("Unix IPC listener bound to {path}");
            Ok(Self {
                listener,
                path: path.to_string(),
            })
        }

        /// Accept the next incoming connection.
        pub async fn accept(&self) -> Result<UnixTransport> {
            let (stream, _addr) = self
                .listener
                .accept()
                .await
                .map_err(|e| Error::Ipc(format!("Accept failed: {e}")))?;
            debug!("Accepted Unix IPC connection");
            Ok(UnixTransport { stream })
        }

        /// Return the socket path.
        pub fn path(&self) -> &str {
            &self.path
        }
    }

    impl Drop for UnixListener {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.path);
        }
    }

    /// Bidirectional IPC transport over a Unix domain socket.
    pub struct UnixTransport {
        stream: UnixStream,
    }

    impl UnixTransport {
        /// Connect to a Unix domain socket at `path`.
        pub async fn connect(path: &str) -> Result<Self> {
            let stream = UnixStream::connect(path)
                .await
                .map_err(|e| Error::Ipc(format!("Connect failed for {path}: {e}")))?;
            debug!("Connected to Unix IPC server at {path}");
            Ok(Self { stream })
        }
    }

    impl IpcTransport for UnixTransport {
        fn send<'a>(
            &'a mut self,
            msg: &'a IPCMessage,
        ) -> Pin<Box<dyn Future<Output = Result<()>> + Send + 'a>> {
            Box::pin(async move {
                let frame = encode_message(msg)?;
                self.stream
                    .write_all(&frame)
                    .await
                    .map_err(|e| Error::Ipc(format!("Send failed: {e}")))?;
                Ok(())
            })
        }

        fn recv(&mut self) -> Pin<Box<dyn Future<Output = Result<IPCMessage>> + Send + '_>> {
            Box::pin(async move { read_frame(&mut self.stream).await })
        }

        fn close(&mut self) -> Pin<Box<dyn Future<Output = Result<()>> + Send + '_>> {
            Box::pin(async move {
                // Best-effort shutdown — ignore "not connected" errors.
                let _ = self.stream.shutdown().await;
                Ok(())
            })
        }
    }
}

// ---------------------------------------------------------------------------
// Named pipe transport (Windows)
// ---------------------------------------------------------------------------

#[cfg(windows)]
pub mod pipe {
    use super::*;
    use std::io;
    use std::task::{Context, Poll};
    use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
    use tokio::net::windows::named_pipe::{
        ClientOptions, NamedPipeClient, NamedPipeServer, ServerOptions,
    };

    /// A connected named-pipe end: the server side returned by
    /// [`PipeListener::accept`] or the client side from
    /// [`PipeTransport::connect`]. Both wrap the same async byte stream,
    /// so the framing code can treat them uniformly.
    enum PipeStream {
        Server(NamedPipeServer),
        Client(NamedPipeClient),
    }

    impl AsyncRead for PipeStream {
        fn poll_read(
            self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &mut ReadBuf<'_>,
        ) -> Poll<io::Result<()>> {
            match self.get_mut() {
                Self::Server(server) => Pin::new(server).poll_read(cx, buf),
                Self::Client(client) => Pin::new(client).poll_read(cx, buf),
            }
        }
    }

    impl AsyncWrite for PipeStream {
        fn poll_write(
            self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &[u8],
        ) -> Poll<io::Result<usize>> {
            match self.get_mut() {
                Self::Server(server) => Pin::new(server).poll_write(cx, buf),
                Self::Client(client) => Pin::new(client).poll_write(cx, buf),
            }
        }

        fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            match self.get_mut() {
                Self::Server(server) => Pin::new(server).poll_flush(cx),
                Self::Client(client) => Pin::new(client).poll_flush(cx),
            }
        }

        fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            match self.get_mut() {
                Self::Server(server) => Pin::new(server).poll_shutdown(cx),
                Self::Client(client) => Pin::new(client).poll_shutdown(cx),
            }
        }
    }

    /// Listens on a Windows named pipe for incoming IPC connections.
    pub struct PipeListener {
        pipe_name: String,
        /// The pipe instance, created eagerly by [`Self::bind`]
        /// (not lazily in `accept`) so callers can adjust the
        /// pipe object's security descriptor before any client
        /// connects — the confined-renderer spawn grants the
        /// child's AppContainer SID on it (M3-08; an
        /// AppContainer client is refused by the default DACL).
        server: tokio::sync::Mutex<Option<NamedPipeServer>>,
    }

    impl PipeListener {
        /// Create a named pipe listener on `pipe_name` (e.g. `\\.\pipe\spiral-ipc`),
        /// creating the first pipe instance immediately.
        pub fn bind(pipe_name: &str) -> Result<Self> {
            // `write_dac(true)`: the creator handle must carry
            // WRITE_DAC so the security descriptor can be
            // adjusted on a duplicated handle later (the
            // winlaunch pipe grant for confined renderers,
            // M3-08 — without it SetSecurityInfo on the
            // duplicate fails ACCESS_DENIED).
            let server = ServerOptions::new()
                .first_pipe_instance(false)
                .write_dac(true)
                .create(pipe_name)
                .map_err(|e| Error::Ipc(format!("Pipe create failed: {e}")))?;
            debug!("Named pipe IPC listener registered for {pipe_name}");
            Ok(Self {
                pipe_name: pipe_name.to_string(),
                server: tokio::sync::Mutex::new(Some(server)),
            })
        }

        /// Accept the next incoming connection (once: the
        /// listener holds a single pipe instance).
        pub async fn accept(&self) -> Result<PipeTransport> {
            let mut guard = self.server.lock().await;
            let server = guard.take().ok_or_else(|| {
                Error::Ipc("named pipe listener already accepted its instance".to_string())
            })?;
            server
                .connect()
                .await
                .map_err(|e| Error::Ipc(format!("Pipe connect failed: {e}")))?;
            debug!("Accepted named pipe IPC connection");
            Ok(PipeTransport {
                pipe: PipeStream::Server(server),
            })
        }

        pub fn pipe_name(&self) -> &str {
            &self.pipe_name
        }

        /// The raw handle value of the pipe server instance in
        /// this process, as a plain integer. Callers that must
        /// adjust the pipe object's security descriptor before
        /// accepting (the confined-renderer spawn grants the
        /// child AppContainer SID via the winlaunch helper,
        /// which duplicates the handle) pass this value across;
        /// no `unsafe` is exposed here.
        pub async fn instance_handle(&self) -> Option<u64> {
            use std::os::windows::io::AsRawHandle;
            let guard = self.server.lock().await;
            guard
                .as_ref()
                .map(|server| server.as_raw_handle() as usize as u64)
        }
    }

    /// Bidirectional IPC transport over a Windows named pipe.
    pub struct PipeTransport {
        pipe: PipeStream,
    }

    impl PipeTransport {
        /// Connect to a named pipe at `pipe_name`.
        ///
        /// The server pipe must already exist (see [`PipeListener`]); a
        /// single open attempt is made, mirroring `UnixTransport::connect`.
        /// Kept `async` for symmetry with the Unix backend even though
        /// tokio's client open is synchronous.
        // `async_without_await` was renamed `unused_async`; allow both
        // spellings (plus unknown_lints) so either clippy accepts it.
        #[allow(unknown_lints, clippy::async_without_await, clippy::unused_async)]
        pub async fn connect(pipe_name: &str) -> Result<Self> {
            let client = ClientOptions::new()
                .open(pipe_name)
                .map_err(|e| Error::Ipc(format!("Pipe connect failed: {e}")))?;
            debug!("Connected to named pipe IPC server at {pipe_name}");
            Ok(Self {
                pipe: PipeStream::Client(client),
            })
        }
    }

    impl IpcTransport for PipeTransport {
        fn send<'a>(
            &'a mut self,
            msg: &'a IPCMessage,
        ) -> Pin<Box<dyn Future<Output = Result<()>> + Send + 'a>> {
            Box::pin(async move {
                let frame = encode_message(msg)?;
                self.pipe
                    .write_all(&frame)
                    .await
                    .map_err(|e| Error::Ipc(format!("Send failed: {e}")))?;
                Ok(())
            })
        }

        fn recv(&mut self) -> Pin<Box<dyn Future<Output = Result<IPCMessage>> + Send + '_>> {
            Box::pin(async move { read_frame(&mut self.pipe).await })
        }

        fn close(&mut self) -> Pin<Box<dyn Future<Output = Result<()>> + Send + '_>> {
            Box::pin(async move {
                self.pipe
                    .shutdown()
                    .await
                    .map_err(|e| Error::Ipc(format!("Shutdown failed: {e}")))?;
                Ok(())
            })
        }
    }
}

// ---------------------------------------------------------------------------
// Mock transport (for testing)
// ---------------------------------------------------------------------------

/// In-memory transport backed by tokio MPSC channels.
///
/// Create a connected pair with `MockTransport::pair()`.
pub struct MockTransport {
    tx: tokio::sync::mpsc::Sender<Vec<u8>>,
    rx: tokio::sync::mpsc::Receiver<Vec<u8>>,
}

impl MockTransport {
    /// Channel buffer capacity for `pair()`.
    const PAIR_CAPACITY: usize = 64;

    /// Create a connected pair of mock transports.
    ///
    /// Messages sent on one side are received on the other.
    pub fn pair() -> (MockTransport, MockTransport) {
        let (tx_a, rx_b) = tokio::sync::mpsc::channel(Self::PAIR_CAPACITY);
        let (tx_b, rx_a) = tokio::sync::mpsc::channel(Self::PAIR_CAPACITY);
        (
            MockTransport { tx: tx_a, rx: rx_a },
            MockTransport { tx: tx_b, rx: rx_b },
        )
    }
}

impl IpcTransport for MockTransport {
    fn send<'a>(
        &'a mut self,
        msg: &'a IPCMessage,
    ) -> Pin<Box<dyn Future<Output = Result<()>> + Send + 'a>> {
        Box::pin(async move {
            let frame = encode_message(msg)?;
            self.tx
                .send(frame)
                .await
                .map_err(|_| Error::Ipc("Channel closed".to_string()))
        })
    }

    fn recv(&mut self) -> Pin<Box<dyn Future<Output = Result<IPCMessage>> + Send + '_>> {
        Box::pin(async move {
            let frame = self
                .rx
                .recv()
                .await
                .ok_or_else(|| Error::Ipc("Channel closed".to_string()))?;
            let (msg, _) = decode_message(&frame)?;
            Ok(msg)
        })
    }

    fn close(&mut self) -> Pin<Box<dyn Future<Output = Result<()>> + Send + '_>> {
        Box::pin(async move {
            // Dropping the sender signals closure to the remote side.
            // We can't drop self.tx in-place, but we can close it.
            self.tx.closed().await;
            Ok(())
        })
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use spiral_core::{BrowserToRenderer, InputEvent, LogLevel, RendererToBrowser, TabId};

    const TAB: TabId = TabId(1);

    // -- Framing unit tests (task 2.3) ------------------------------------

    #[test]
    fn encode_decode_round_trip() {
        let msg = IPCMessage::BrowserToRenderer(BrowserToRenderer::Navigate {
            tab_id: TAB,
            url: "https://example.com".to_string(),
            initiator: None,
        });
        let frame = encode_message(&msg).unwrap();
        let (decoded, consumed) = decode_message(&frame).unwrap();
        assert_eq!(consumed, frame.len());
        match decoded {
            IPCMessage::BrowserToRenderer(BrowserToRenderer::Navigate { url, .. }) => {
                assert_eq!(url, "https://example.com");
            }
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn encode_decode_large_payload() {
        let large_url = "https://example.com/".to_string() + &"a".repeat(100_000);
        let msg = IPCMessage::BrowserToRenderer(BrowserToRenderer::Navigate {
            tab_id: TAB,
            url: large_url.clone(),
            initiator: None,
        });
        let frame = encode_message(&msg).unwrap();
        assert!(frame.len() > 100_000);
        let (decoded, _) = decode_message(&frame).unwrap();
        match decoded {
            IPCMessage::BrowserToRenderer(BrowserToRenderer::Navigate { url, .. }) => {
                assert_eq!(url, large_url);
            }
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn decode_frame_too_short() {
        let result = decode_message(&[0, 0]);
        assert!(result.is_err());
    }

    #[test]
    fn decode_incomplete_payload() {
        // Header says 100 bytes but only 2 bytes of payload follow
        let mut frame = vec![100, 0, 0, 0, 0, 0, 0, 0];
        frame.extend_from_slice(&[0xAA, 0xBB]);
        let result = decode_message(&frame);
        assert!(result.is_err());
        assert!(
            result.unwrap_err().to_string().contains("Incomplete"),
            "expected incomplete payload error"
        );
    }

    #[test]
    fn decode_zero_length_payload() {
        // Valid header but zero-length payload should fail to deserialise
        let frame = [0, 0, 0, 0, 0, 0, 0, 0];
        let result = decode_message(&frame);
        assert!(result.is_err());
    }

    #[test]
    fn decode_trailing_bytes_in_payload_errors() {
        // Extra byte inside the declared payload length is corruption: the
        // encoder never produces it, so decoding must fail, not ignore it.
        // The checksum is recomputed over the corrupted payload so the
        // refusal is the trailing-byte check, not the checksum.
        let msg = IPCMessage::BrowserToRenderer(BrowserToRenderer::Reload { tab_id: TAB });
        let frame = encode_message(&msg).unwrap();
        let mut payload = frame[FRAME_HEADER_LEN..].to_vec();
        payload.push(0xAA);
        let mut corrupted = (payload.len() as u32).to_le_bytes().to_vec();
        corrupted.extend_from_slice(&frame_checksum(&payload).to_le_bytes());
        corrupted.extend_from_slice(&payload);
        let result = decode_message(&corrupted);
        assert!(result.is_err(), "trailing payload bytes must be rejected");
    }

    #[test]
    fn checksum_matches_fnv1a_vectors() {
        // FNV-1a-32: empty input is the offset basis.
        assert_eq!(frame_checksum(b""), 0x811c_9dc5);
        assert_eq!(frame_checksum(b"a"), 0xe40c_292c);
        assert_eq!(frame_checksum(b"foobar"), 0xbf9c_f968);
    }

    #[test]
    fn decode_checksum_mismatch_errors() {
        let msg = IPCMessage::BrowserToRenderer(BrowserToRenderer::Reload { tab_id: TAB });
        let mut frame = encode_message(&msg).unwrap();
        // Flip a payload bit; the header checksum no longer matches.
        let last = frame.len() - 1;
        frame[last] ^= 0xFF;
        let result = decode_message(&frame);
        assert!(result.is_err(), "corrupted payload must be rejected");
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("checksum mismatch"),
            "expected checksum refusal"
        );
    }

    #[test]
    fn decode_over_cap_frame_errors_before_reading_payload() {
        let mut frame = ((MAX_FRAME_LEN + 1) as u32).to_le_bytes().to_vec();
        frame.extend_from_slice(&0u32.to_le_bytes());
        let result = decode_message(&frame);
        assert!(result.is_err());
        assert!(
            result.unwrap_err().to_string().contains("too large"),
            "expected over-cap refusal"
        );
    }

    #[test]
    fn decode_truncated_header() {
        let result = decode_message(&[]);
        assert!(result.is_err());
    }

    #[test]
    fn framing_consumed_bytes_match() {
        let msg = IPCMessage::BrowserToRenderer(BrowserToRenderer::Reload { tab_id: TAB });
        let frame = encode_message(&msg).unwrap();
        let (_, consumed) = decode_message(&frame).unwrap();
        assert_eq!(consumed, frame.len());
    }

    // -- MockTransport echo tests (task 2.4) ------------------------------

    async fn echo_through_transport(
        client: &mut impl IpcTransport,
        server: &mut impl IpcTransport,
    ) {
        let msg = IPCMessage::BrowserToRenderer(BrowserToRenderer::Navigate {
            tab_id: TAB,
            url: "https://spiral-browser.example".to_string(),
            initiator: None,
        });
        client.send(&msg).await.unwrap();
        let received = server.recv().await.unwrap();
        match received {
            IPCMessage::BrowserToRenderer(BrowserToRenderer::Navigate { url, .. }) => {
                assert_eq!(url, "https://spiral-browser.example");
            }
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[tokio::test]
    async fn mock_echo_navigate() {
        let (mut client, mut server) = MockTransport::pair();
        echo_through_transport(&mut client, &mut server).await;
    }

    async fn round_trip_various_messages(
        client: &mut impl IpcTransport,
        server: &mut impl IpcTransport,
    ) {
        let messages = vec![
            IPCMessage::BrowserToRenderer(BrowserToRenderer::Navigate {
                tab_id: TAB,
                url: "https://one.example".to_string(),
                initiator: None,
            }),
            IPCMessage::BrowserToRenderer(BrowserToRenderer::Reload { tab_id: TAB }),
            IPCMessage::BrowserToRenderer(BrowserToRenderer::Stop { tab_id: TAB }),
            IPCMessage::BrowserToRenderer(BrowserToRenderer::Resize {
                tab_id: TAB,
                width: 1920.0,
                height: 1080.0,
                scale: 1.0,
                respond: true,
            }),
            IPCMessage::BrowserToRenderer(BrowserToRenderer::InputEvent {
                tab_id: TAB,
                event: InputEvent::MouseDown {
                    x: 100.0,
                    y: 200.0,
                    button: spiral_core::MouseButton::Right,
                },
            }),
            IPCMessage::RendererToBrowser(RendererToBrowser::DOMLoaded {
                tab_id: TAB,
                title: "Test Page".to_string(),
                url: "https://test.example".to_string(),
            }),
            IPCMessage::RendererToBrowser(RendererToBrowser::LoadProgress {
                tab_id: TAB,
                progress: 0.75,
            }),
            IPCMessage::RendererToBrowser(RendererToBrowser::NavigateComplete {
                tab_id: TAB,
                url: "https://done.example".to_string(),
                title: "Done Page".to_string(),
            }),
            IPCMessage::RendererToBrowser(RendererToBrowser::RequestNavigate {
                tab_id: TAB,
                url: "https://click.example".to_string(),
            }),
            IPCMessage::RendererToBrowser(RendererToBrowser::ConsoleMessage {
                tab_id: TAB,
                level: LogLevel::Error,
                text: "something broke".to_string(),
            }),
        ];

        for original in &messages {
            client.send(original).await.unwrap();
        }
        for original in &messages {
            let received = server.recv().await.unwrap();
            let orig_bytes = encode_payload(original).unwrap();
            let recv_bytes = encode_payload(&received).unwrap();
            assert_eq!(orig_bytes, recv_bytes);
        }
    }

    #[tokio::test]
    async fn mock_round_trip_all_variants() {
        let (mut client, mut server) = MockTransport::pair();
        round_trip_various_messages(&mut client, &mut server).await;
    }

    #[tokio::test]
    async fn mock_bidirectional_echo() {
        let (mut side_a, mut side_b) = MockTransport::pair();

        let msg_a = IPCMessage::BrowserToRenderer(BrowserToRenderer::Navigate {
            tab_id: TAB,
            url: "a->b".to_string(),
            initiator: None,
        });
        let msg_b = IPCMessage::RendererToBrowser(RendererToBrowser::DOMLoaded {
            tab_id: TAB,
            title: "b->a".to_string(),
            url: "https://b.example".to_string(),
        });

        side_a.send(&msg_a).await.unwrap();
        side_b.send(&msg_b).await.unwrap();

        let recv_b = side_b.recv().await.unwrap();
        let recv_a = side_a.recv().await.unwrap();

        match recv_b {
            IPCMessage::BrowserToRenderer(BrowserToRenderer::Navigate { url, .. }) => {
                assert_eq!(url, "a->b");
            }
            other => panic!("unexpected: {other:?}"),
        }
        match recv_a {
            IPCMessage::RendererToBrowser(RendererToBrowser::DOMLoaded { title, .. }) => {
                assert_eq!(title, "b->a");
            }
            other => panic!("unexpected: {other:?}"),
        }
    }

    // -- MockTransport channel lifecycle (task 2.5) -----------------------

    #[tokio::test]
    async fn mock_recv_after_sender_drop_returns_error() {
        let (client, server) = MockTransport::pair();
        drop(client);
        let mut server = server;
        let result = server.recv().await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn mock_multiple_messages_in_order() {
        let (mut client, mut server) = MockTransport::pair();

        for i in 0..50u64 {
            let msg = IPCMessage::RendererToBrowser(RendererToBrowser::LoadProgress {
                tab_id: TAB,
                progress: i as f32 / 50.0,
            });
            client.send(&msg).await.unwrap();
        }

        for i in 0..50u64 {
            let msg = server.recv().await.unwrap();
            match msg {
                IPCMessage::RendererToBrowser(RendererToBrowser::LoadProgress {
                    progress, ..
                }) => {
                    let expected = i as f32 / 50.0;
                    assert!(
                        (progress - expected).abs() < f32::EPSILON,
                        "progress mismatch at index {i}: {progress} != {expected}"
                    );
                }
                other => panic!("unexpected: {other:?}"),
            }
        }
    }

    #[tokio::test]
    async fn mock_send_applies_backpressure_when_channel_full() {
        // M2-13 backpressure: the mock channel is bounded, so once
        // it is full a further send must pend (not buffer
        // unboundedly), and must complete once the receiver drains
        // one slot.
        use std::time::Duration;
        let (mut client, mut server) = MockTransport::pair();
        let msg = IPCMessage::BrowserToRenderer(BrowserToRenderer::Reload { tab_id: TAB });
        for _ in 0..MockTransport::PAIR_CAPACITY {
            client.send(&msg).await.unwrap();
        }
        let blocked = tokio::time::timeout(Duration::from_millis(100), client.send(&msg)).await;
        assert!(
            blocked.is_err(),
            "send into a full bounded channel must pend (backpressure)"
        );
        server.recv().await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), client.send(&msg))
            .await
            .expect("send must complete after a slot frees")
            .unwrap();
    }

    // -- Unix transport integration test (task 2.1) -----------------------

    #[cfg(unix)]
    #[tokio::test]
    async fn unix_echo_round_trip() {
        use std::time::Duration;
        let socket_path = format!("/tmp/spiral-ipc-test-{}", std::process::id());
        let listener = unix::UnixListener::bind(&socket_path).unwrap();

        let handle = tokio::spawn(async move {
            let mut server = listener.accept().await.unwrap();
            let msg = server.recv().await.unwrap();
            server.send(&msg).await.unwrap();
            server.close().await.unwrap();
        });

        let mut client = unix::UnixTransport::connect(&socket_path).await.unwrap();
        let msg = IPCMessage::BrowserToRenderer(BrowserToRenderer::Navigate {
            tab_id: TAB,
            url: "https://unix-socket-test.example".to_string(),
            initiator: None,
        });
        client.send(&msg).await.unwrap();
        let reply = tokio::time::timeout(Duration::from_secs(5), client.recv())
            .await
            .expect("timeout waiting for reply")
            .expect("recv failed");
        match reply {
            IPCMessage::BrowserToRenderer(BrowserToRenderer::Navigate { url, .. }) => {
                assert_eq!(url, "https://unix-socket-test.example");
            }
            other => panic!("unexpected: {other:?}"),
        }
        client.close().await.unwrap();
        handle.await.unwrap();
    }

    // -- Named pipe transport integration test (Windows) -------------------
    //
    // Mirror of `unix_echo_round_trip` for the Windows backend. The client
    // `PipeListener::bind` creates the pipe instance, so the first open
    // should succeed; the brief retry only tolerates a slow CI runner.

    #[cfg(windows)]
    #[tokio::test]
    async fn pipe_echo_round_trip() {
        use std::time::Duration;

        let pipe_name = format!(r"\\.\pipe\spiral-ipc-test-{}", std::process::id());
        let listener = pipe::PipeListener::bind(&pipe_name).unwrap();

        let handle = tokio::spawn(async move {
            let mut server = listener.accept().await.unwrap();
            let msg = server.recv().await.unwrap();
            server.send(&msg).await.unwrap();
            server.close().await.unwrap();
        });

        let mut client = {
            let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
            loop {
                match pipe::PipeTransport::connect(&pipe_name).await {
                    Ok(client) => break client,
                    Err(e) => {
                        assert!(
                            tokio::time::Instant::now() < deadline,
                            "pipe connect never succeeded: {e}"
                        );
                        tokio::time::sleep(Duration::from_millis(50)).await;
                    }
                }
            }
        };
        let msg = IPCMessage::BrowserToRenderer(BrowserToRenderer::Navigate {
            tab_id: TAB,
            url: "https://named-pipe-test.example".to_string(),
            initiator: None,
        });
        client.send(&msg).await.unwrap();
        let reply = tokio::time::timeout(Duration::from_secs(5), client.recv())
            .await
            .expect("timeout waiting for reply")
            .expect("recv failed");
        match reply {
            IPCMessage::BrowserToRenderer(BrowserToRenderer::Navigate { url, .. }) => {
                assert_eq!(url, "https://named-pipe-test.example");
            }
            other => panic!("unexpected: {other:?}"),
        }
        client.close().await.unwrap();
        handle.await.unwrap();
    }

    // -- Integration: spiral-core types through transport (task 2.7) ------

    #[tokio::test]
    async fn core_types_through_mock_transport() {
        let (mut browser, mut renderer) = MockTransport::pair();

        // Browser sends navigate
        browser
            .send(&IPCMessage::BrowserToRenderer(
                BrowserToRenderer::Navigate {
                    tab_id: TAB,
                    url: "https://spiral.example".to_string(),
                    initiator: None,
                },
            ))
            .await
            .unwrap();

        // Renderer receives and acknowledges with DOMLoaded
        let nav = renderer.recv().await.unwrap();
        match &nav {
            IPCMessage::BrowserToRenderer(BrowserToRenderer::Navigate { url, .. }) => {
                assert_eq!(url, "https://spiral.example");
            }
            other => panic!("unexpected: {other:?}"),
        }

        renderer
            .send(&IPCMessage::RendererToBrowser(
                RendererToBrowser::DOMLoaded {
                    tab_id: TAB,
                    title: "Spiral".to_string(),
                    url: "https://spiral.example".to_string(),
                },
            ))
            .await
            .unwrap();

        browser
            .send(&IPCMessage::BrowserToRenderer(BrowserToRenderer::Resize {
                tab_id: TAB,
                width: 1280.0,
                height: 720.0,
                scale: 1.0,
                respond: true,
            }))
            .await
            .unwrap();

        renderer
            .send(&IPCMessage::RendererToBrowser(
                RendererToBrowser::LoadProgress {
                    tab_id: TAB,
                    progress: 1.0,
                },
            ))
            .await
            .unwrap();

        renderer
            .send(&IPCMessage::RendererToBrowser(
                RendererToBrowser::NavigateComplete {
                    tab_id: TAB,
                    url: "https://spiral.example".to_string(),
                    title: "Spiral".to_string(),
                },
            ))
            .await
            .unwrap();

        // Verify all messages arrive in order
        let dom_loaded = browser.recv().await.unwrap();
        assert!(matches!(
            dom_loaded,
            IPCMessage::RendererToBrowser(RendererToBrowser::DOMLoaded { .. })
        ));

        let resize = renderer.recv().await.unwrap();
        assert!(matches!(
            resize,
            IPCMessage::BrowserToRenderer(BrowserToRenderer::Resize { .. })
        ));

        let progress = browser.recv().await.unwrap();
        assert!(matches!(
            progress,
            IPCMessage::RendererToBrowser(RendererToBrowser::LoadProgress { .. })
        ));

        let nav_complete = browser.recv().await.unwrap();
        assert!(matches!(
            nav_complete,
            IPCMessage::RendererToBrowser(RendererToBrowser::NavigateComplete { .. })
        ));
    }

    // -- Fuzz smoke test (task 2.6) --------------------------------------
    // Exercises the decoder with many structured malformed inputs to ensure
    // it never panics — only returns Err.

    #[test]
    fn fuzz_smoke_decode_never_panics() {
        let inputs: Vec<Vec<u8>> = vec![
            // empty
            vec![],
            // truncated header
            vec![0],
            vec![0, 0],
            vec![0, 0, 0],
            // header claims huge payload
            vec![0xFF, 0xFF, 0xFF, 0xFF],
            // header claims 1 byte, no payload
            vec![1, 0, 0, 0],
            // header claims 0 bytes, valid header
            vec![0, 0, 0, 0],
            // header + truncated payload
            vec![10, 0, 0, 0, 1, 2, 3],
            // valid header (4 bytes) + garbage payload
            vec![4, 0, 0, 0, 0xFF, 0xFE, 0xFD, 0xFC],
            // valid header + random-ish data
            vec![8, 0, 0, 0, 1, 2, 3, 4, 5, 6, 7, 8],
            // multiple frames concatenated
            {
                let msg = IPCMessage::BrowserToRenderer(BrowserToRenderer::Reload { tab_id: TAB });
                let frame = encode_message(&msg).unwrap();
                let mut multi = frame.clone();
                multi.extend_from_slice(&frame);
                multi.extend_from_slice(&[0, 0, 0, 0]); // garbage frame
                multi
            },
        ];

        for (i, input) in inputs.iter().enumerate() {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let _ = decode_message(input);
            }));
            assert!(
                result.is_ok(),
                "decode_message panicked on input #{i}: {input:02X?}"
            );
        }
    }

    #[test]
    fn fuzz_smoke_decode_random_u8_permutations() {
        // Try all single-byte values as a header[0] with known-good trailing bytes
        for b in 0..=255u8 {
            let input = vec![b, 0, 0, 0, 0xAA, 0xBB, 0xCC, 0xDD];
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let _ = decode_message(&input);
            }));
            assert!(
                result.is_ok(),
                "decode_message panicked on [{b:#04x}, 0, 0, 0, 0xAA, 0xBB, 0xCC, 0xDD]"
            );
        }
    }
}
