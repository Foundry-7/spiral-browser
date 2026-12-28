//! WebSocket client (RFC 6455): handshake, framed messaging.
//!
//! The client is transport-agnostic: [`perform_handshake`] takes
//! any `AsyncRead + AsyncWrite` stream — plain TCP for `ws://`,
//! the rustls-upgraded stream for `wss://` (assembled by
//! `spiral-network`'s `Client::connect_websocket`). Client frames
//! are always masked with a fresh `getrandom` mask; server frames
//! must be unmasked, fragmented messages are reassembled,
//! ping frames are answered with pong automatically (and still
//! surfaced), and payloads are capped at
//! [`MAX_FRAME_PAYLOAD`] bytes.
//!
//! Errors are returned as `Error::Network` with the failure
//! named; a clean transport EOF at a frame boundary is
//! `Ok(None)` from [`WebSocket::recv`], never a fabricated
//! message.

use base64::Engine as _;
use sha1::{Digest as _, Sha1};
use spiral_core::{Error, Result};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};

/// The RFC 6455 §4.2.2 magic GUID mixed into the accept key.
pub const WS_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

/// Maximum accepted frame payload (16 MiB). Larger frames are a
/// protocol error: unbounded buffering of a hostile peer's frame
/// is exactly the memory behaviour Spiral refuses.
pub const MAX_FRAME_PAYLOAD: u64 = 16 * 1024 * 1024;

/// Compute `Sec-WebSocket-Accept` for a client key (RFC 6455
/// §4.2.2): `base64(sha1(key + GUID))`.
#[must_use]
pub fn compute_accept_key(client_key: &str) -> String {
    let mut hasher = Sha1::new();
    hasher.update(client_key.as_bytes());
    hasher.update(WS_GUID.as_bytes());
    base64::engine::general_purpose::STANDARD.encode(hasher.finalize())
}

/// Generate a fresh `Sec-WebSocket-Key`: base64 of 16 random
/// bytes from the OS (RFC 6455 §4.1).
///
/// # Errors
///
/// Returns [`Error::Network`] when the OS random source fails.
pub fn generate_client_key() -> Result<String> {
    let mut nonce = [0u8; 16];
    getrandom::fill(&mut nonce)
        .map_err(|e| Error::Network(format!("WebSocket nonce generation failed: {e}")))?;
    Ok(base64::engine::general_purpose::STANDARD.encode(nonce))
}

/// A complete WebSocket message delivered by [`WebSocket::recv`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WebSocketMessage {
    /// A text message (UTF-8 validated).
    Text(String),
    /// A binary message.
    Binary(Vec<u8>),
    /// A ping (a pong has already been sent in reply).
    Ping(Vec<u8>),
    /// A pong.
    Pong(Vec<u8>),
    /// A close frame: optional `(status code, reason)`.
    Close(Option<(u16, String)>),
}

/// Objects that can carry a WebSocket: any async duplex stream.
pub trait WebSocketStream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> WebSocketStream for T {}

/// Frame opcodes (RFC 6455 §5.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Opcode {
    Continuation,
    Text,
    Binary,
    Close,
    Ping,
    Pong,
}

impl Opcode {
    fn from_bits(bits: u8) -> Result<Self> {
        match bits {
            0 => Ok(Self::Continuation),
            1 => Ok(Self::Text),
            2 => Ok(Self::Binary),
            8 => Ok(Self::Close),
            9 => Ok(Self::Ping),
            10 => Ok(Self::Pong),
            other => Err(Error::Network(format!(
                "WebSocket protocol error: unknown opcode {other}"
            ))),
        }
    }

    fn bits(self) -> u8 {
        match self {
            Self::Continuation => 0,
            Self::Text => 1,
            Self::Binary => 2,
            Self::Close => 8,
            Self::Ping => 9,
            Self::Pong => 10,
        }
    }
}

/// A connected WebSocket (post-handshake).
pub struct WebSocket {
    stream: BufReader<Box<dyn WebSocketStream>>,
    fragmented: Option<(Opcode, Vec<u8>)>,
    close_sent: bool,
    /// The 101 response's headers (lowercased name → value, in
    /// wire order), surfaced so the client can record
    /// `Strict-Transport-Security` from `wss` handshakes exactly
    /// as it records it from `https` responses (M3-47).
    handshake_headers: Vec<(String, String)>,
}

impl WebSocket {
    // Test-only constructor: production WebSockets are created
    // exclusively by `perform_handshake` after validation.
    #[cfg(test)]
    fn from_stream<S: WebSocketStream + 'static>(stream: S) -> Self {
        Self {
            stream: BufReader::new(Box::new(stream)),
            fragmented: None,
            close_sent: false,
            handshake_headers: Vec::new(),
        }
    }

    /// Whether a close frame has been sent.
    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.close_sent
    }

    /// The handshake response's headers, as `(lowercased name,
    /// value)` pairs in wire order (duplicates preserved) —
    /// e.g. a `strict-transport-security` entry on a `wss://`
    /// handshake the client records into its HSTS store
    /// (M3-47).
    #[must_use]
    pub fn handshake_headers(&self) -> &[(String, String)] {
        &self.handshake_headers
    }

    /// Send a text message.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Network`] on transport failure.
    pub async fn send_text(&mut self, text: &str) -> Result<()> {
        self.send_frame(Opcode::Text, text.as_bytes()).await
    }

    /// Send a binary message.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Network`] on transport failure.
    pub async fn send_binary(&mut self, data: &[u8]) -> Result<()> {
        self.send_frame(Opcode::Binary, data).await
    }

    /// Send a ping (control frames are capped at 125 bytes by
    /// the protocol; larger payloads are refused, not truncated).
    ///
    /// # Errors
    ///
    /// Returns [`Error::Network`] on transport failure or an
    /// over-long payload.
    pub async fn send_ping(&mut self, data: &[u8]) -> Result<()> {
        if data.len() > 125 {
            return Err(Error::Network(format!(
                "WebSocket ping payload {} bytes exceeds the 125-byte control limit",
                data.len()
            )));
        }
        self.send_frame(Opcode::Ping, data).await
    }

    /// Send a close frame (status 1000, no reason) once; further
    /// calls are no-ops returning `Ok`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Network`] on transport failure.
    pub async fn close(&mut self) -> Result<()> {
        if self.close_sent {
            return Ok(());
        }
        self.close_sent = true;
        self.send_frame(Opcode::Close, &[0x03, 0xE8]).await
    }

    /// Receive the next complete message.
    ///
    /// Fragmented messages are reassembled. Ping frames trigger
    /// an automatic pong before the `Ping` message is returned.
    /// A clean EOF at a frame boundary yields `Ok(None)`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Network`] on transport failure or any
    /// framing/protocol violation (mid-frame EOF, masked server
    /// frame, oversized payload, invalid UTF-8 in a text
    /// message, stray continuation, …).
    pub async fn recv(&mut self) -> Result<Option<WebSocketMessage>> {
        loop {
            let Some(frame) = self.read_frame().await? else {
                return Ok(None);
            };
            let (fin, opcode, payload) = frame;
            match opcode {
                Opcode::Ping => {
                    self.send_frame(Opcode::Pong, &payload).await?;
                    return Ok(Some(WebSocketMessage::Ping(payload)));
                }
                Opcode::Pong => return Ok(Some(WebSocketMessage::Pong(payload))),
                Opcode::Close => {
                    let parsed = parse_close_payload(&payload)?;
                    if !self.close_sent {
                        self.close_sent = true;
                        if let Err(e) = self.send_frame(Opcode::Close, &[]).await {
                            log::debug!("WebSocket close echo failed: {e}");
                        }
                    }
                    return Ok(Some(WebSocketMessage::Close(parsed)));
                }
                Opcode::Continuation => {
                    let (data_opcode, mut assembled) = self.fragmented.take().ok_or_else(|| {
                        Error::Network(
                            "WebSocket protocol error: continuation without a \
                                 fragmented message"
                                .to_string(),
                        )
                    })?;
                    assembled.extend_from_slice(&payload);
                    if assembled.len() as u64 > MAX_FRAME_PAYLOAD {
                        return Err(oversized_error());
                    }
                    if fin {
                        return data_message(data_opcode, assembled).map(Some);
                    }
                    self.fragmented = Some((data_opcode, assembled));
                }
                Opcode::Text | Opcode::Binary => {
                    if self.fragmented.is_some() {
                        return Err(Error::Network(
                            "WebSocket protocol error: new message during \
                             fragmented message"
                                .to_string(),
                        ));
                    }
                    if fin {
                        return data_message(opcode, payload).map(Some);
                    }
                    self.fragmented = Some((opcode, payload));
                }
            }
        }
    }

    async fn send_frame(&mut self, opcode: Opcode, payload: &[u8]) -> Result<()> {
        send_frame_to(&mut self.stream, opcode, payload).await
    }

    async fn read_frame(&mut self) -> Result<Option<(bool, Opcode, Vec<u8>)>> {
        read_frame_from(&mut self.stream).await
    }
}

/// Write one masked client frame to `stream` (M3-90: shared by
/// [`WebSocket`] and the split [`WebSocketWriter`]).
async fn send_frame_to<W: AsyncWrite + Unpin>(
    stream: &mut W,
    opcode: Opcode,
    payload: &[u8],
) -> Result<()> {
    let mut frame = Vec::with_capacity(payload.len() + 14);
    frame.push(0x80 | opcode.bits());
    let len = payload.len();
    if len < 126 {
        frame.push(0x80 | len as u8);
    } else if len <= u16::MAX as usize {
        frame.push(0x80 | 126);
        frame.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        frame.push(0x80 | 127);
        frame.extend_from_slice(&(len as u64).to_be_bytes());
    }
    let mut mask = [0u8; 4];
    getrandom::fill(&mut mask)
        .map_err(|e| Error::Network(format!("WebSocket mask generation failed: {e}")))?;
    frame.extend_from_slice(&mask);
    frame.extend(payload.iter().zip(mask.iter().cycle()).map(|(b, m)| b ^ m));
    stream
        .write_all(&frame)
        .await
        .map_err(|e| Error::Network(format!("WebSocket send failed: {e}")))?;
    stream
        .flush()
        .await
        .map_err(|e| Error::Network(format!("WebSocket send failed: {e}")))?;
    Ok(())
}

/// Read one complete frame from `stream` (M3-90: shared by
/// [`WebSocket`] and the split [`WebSocketReader`]).
async fn read_frame_from<R: AsyncRead + Unpin>(
    stream: &mut R,
) -> Result<Option<(bool, Opcode, Vec<u8>)>> {
    // Read the first header byte on its own so a clean EOF at a
    // frame boundary (`Ok(None)`) is distinguishable from a
    // truncated frame (an error).
    let mut first = [0u8; 1];
    let n = stream
        .read(&mut first)
        .await
        .map_err(|e| Error::Network(format!("WebSocket receive failed: {e}")))?;
    if n == 0 {
        return Ok(None);
    }
    let mut head = [first[0], 0u8];
    read_exact_midframe(stream, &mut head[1..]).await?;
    let fin = head[0] & 0x80 != 0;
    if head[0] & 0x70 != 0 {
        return Err(Error::Network(
            "WebSocket protocol error: RSV bits set".to_string(),
        ));
    }
    let opcode = Opcode::from_bits(head[0] & 0x0f)?;
    if head[1] & 0x80 != 0 {
        return Err(Error::Network(
            "WebSocket protocol error: masked server frame".to_string(),
        ));
    }
    let len7 = head[1] & 0x7f;
    let payload_len: u64 = match len7 {
        126 => {
            let mut ext = [0u8; 2];
            read_exact_midframe(stream, &mut ext).await?;
            u16::from_be_bytes(ext) as u64
        }
        127 => {
            let mut ext = [0u8; 8];
            read_exact_midframe(stream, &mut ext).await?;
            u64::from_be_bytes(ext)
        }
        n => u64::from(n),
    };
    if payload_len > MAX_FRAME_PAYLOAD {
        return Err(oversized_error());
    }
    let mut payload = vec![0u8; payload_len as usize];
    read_exact_midframe(stream, &mut payload).await?;
    Ok(Some((fin, opcode, payload)))
}

async fn read_exact_midframe<R: AsyncRead + Unpin>(stream: &mut R, buf: &mut [u8]) -> Result<()> {
    stream
        .read_exact(buf)
        .await
        .map_err(|e| Error::Network(format!("WebSocket protocol error: truncated frame: {e}")))?;
    Ok(())
}

/// The sending half of a split [`WebSocket`] (M3-90).
///
/// [`WebSocket::split`] separates the read and write paths so
/// a host (the renderer's page-`WebSocket` drain) can receive
/// on a spawned task while sending from its own loop —
/// `recv` is then never cancelled mid-frame by a send.
pub struct WebSocketWriter {
    stream: tokio::io::WriteHalf<BufReader<Box<dyn WebSocketStream>>>,
    close_sent: bool,
}

impl WebSocketWriter {
    /// Send a text message.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Network`] on transport failure.
    pub async fn send_text(&mut self, text: &str) -> Result<()> {
        send_frame_to(&mut self.stream, Opcode::Text, text.as_bytes()).await
    }

    /// Send a binary message.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Network`] on transport failure.
    pub async fn send_binary(&mut self, data: &[u8]) -> Result<()> {
        send_frame_to(&mut self.stream, Opcode::Binary, data).await
    }

    /// Send a pong (the reply to a server ping; control
    /// payloads are capped at 125 bytes, refused not truncated).
    ///
    /// # Errors
    ///
    /// Returns [`Error::Network`] on transport failure or an
    /// over-long payload.
    pub async fn send_pong(&mut self, data: &[u8]) -> Result<()> {
        if data.len() > 125 {
            return Err(Error::Network(format!(
                "WebSocket pong payload {} bytes exceeds the 125-byte control limit",
                data.len()
            )));
        }
        send_frame_to(&mut self.stream, Opcode::Pong, data).await
    }

    /// Send a close frame (status 1000, no reason) once; further
    /// calls are no-ops returning `Ok`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Network`] on transport failure.
    pub async fn close(&mut self) -> Result<()> {
        if self.close_sent {
            return Ok(());
        }
        self.close_sent = true;
        send_frame_to(&mut self.stream, Opcode::Close, &[0x03, 0xE8]).await
    }
}

/// The receiving half of a split [`WebSocket`] (M3-90).
///
/// Unlike [`WebSocket::recv`], this half never replies on its
/// own: pings and close frames are delivered as messages so
/// the owning host can answer them through the
/// [`WebSocketWriter`] half (pong / close echo) exactly once.
pub struct WebSocketReader {
    stream: tokio::io::ReadHalf<BufReader<Box<dyn WebSocketStream>>>,
    fragmented: Option<(Opcode, Vec<u8>)>,
}

impl WebSocketReader {
    /// Receive the next complete message; see
    /// [`WebSocket::recv`] for the framing rules. Ping, pong
    /// and close frames are returned to the caller instead of
    /// being answered here.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Network`] on transport failure or any
    /// framing/protocol violation.
    pub async fn recv(&mut self) -> Result<Option<WebSocketMessage>> {
        loop {
            let Some(frame) = read_frame_from(&mut self.stream).await? else {
                return Ok(None);
            };
            let (fin, opcode, payload) = frame;
            match opcode {
                Opcode::Ping => return Ok(Some(WebSocketMessage::Ping(payload))),
                Opcode::Pong => return Ok(Some(WebSocketMessage::Pong(payload))),
                Opcode::Close => {
                    let parsed = parse_close_payload(&payload)?;
                    return Ok(Some(WebSocketMessage::Close(parsed)));
                }
                Opcode::Continuation => {
                    let (data_opcode, mut assembled) = self.fragmented.take().ok_or_else(|| {
                        Error::Network(
                            "WebSocket protocol error: continuation without a \
                             fragmented message"
                                .to_string(),
                        )
                    })?;
                    assembled.extend_from_slice(&payload);
                    if assembled.len() as u64 > MAX_FRAME_PAYLOAD {
                        return Err(oversized_error());
                    }
                    if fin {
                        return data_message(data_opcode, assembled).map(Some);
                    }
                    self.fragmented = Some((data_opcode, assembled));
                }
                Opcode::Text | Opcode::Binary => {
                    if self.fragmented.is_some() {
                        return Err(Error::Network(
                            "WebSocket protocol error: new message during \
                             fragmented message"
                                .to_string(),
                        ));
                    }
                    if fin {
                        return data_message(opcode, payload).map(Some);
                    }
                    self.fragmented = Some((opcode, payload));
                }
            }
        }
    }
}

impl WebSocket {
    /// Split this socket into independent receiving and
    /// sending halves (M3-90): the reader can be driven to
    /// completion on one task while the writer is used from
    /// another, with no cancellation of a pending `recv`.
    /// Bytes the handshake's buffered reader already pulled
    /// past the header terminator stay with the reader half.
    #[must_use]
    pub fn split(self) -> (WebSocketReader, WebSocketWriter) {
        let (read, write) = tokio::io::split(self.stream);
        (
            WebSocketReader {
                stream: read,
                fragmented: self.fragmented,
            },
            WebSocketWriter {
                stream: write,
                close_sent: self.close_sent,
            },
        )
    }
}

/// The oversized-payload protocol error.
fn oversized_error() -> Error {
    Error::Network(format!(
        "WebSocket protocol error: frame payload exceeds {MAX_FRAME_PAYLOAD} bytes"
    ))
}

/// Build a completed data message, validating text as UTF-8.
fn data_message(opcode: Opcode, payload: Vec<u8>) -> Result<WebSocketMessage> {
    match opcode {
        Opcode::Text => {
            let text = String::from_utf8(payload).map_err(|e| {
                Error::Network(format!("WebSocket protocol error: invalid UTF-8 text: {e}"))
            })?;
            Ok(WebSocketMessage::Text(text))
        }
        Opcode::Binary => Ok(WebSocketMessage::Binary(payload)),
        _ => Err(Error::Network(
            "WebSocket internal error: control opcode reached data_message".to_string(),
        )),
    }
}

/// Parse a close payload into `(code, reason)` when present.
fn parse_close_payload(payload: &[u8]) -> Result<Option<(u16, String)>> {
    if payload.is_empty() {
        return Ok(None);
    }
    if payload.len() == 1 {
        return Err(Error::Network(
            "WebSocket protocol error: 1-byte close payload".to_string(),
        ));
    }
    let code = u16::from_be_bytes([payload[0], payload[1]]);
    let reason = String::from_utf8(payload[2..].to_vec()).map_err(|e| {
        Error::Network(format!(
            "WebSocket protocol error: invalid UTF-8 close reason: {e}"
        ))
    })?;
    Ok(Some((code, reason)))
}

/// Perform the opening handshake (RFC 6455 §4) over an already
/// connected (and, for `wss://`, already TLS-wrapped) stream.
///
/// `host_header` and `path` (origin-form, including any query)
/// form the request line; `origin` is sent when `Some`.
/// The 101 response is validated: status, `Upgrade: websocket`,
/// `Connection: Upgrade`, and a `Sec-WebSocket-Accept` matching
/// the generated key. Any mismatch is an error — a non-WebSocket
/// endpoint is never treated as a successful upgrade. The
/// response headers ride along on the returned [`WebSocket`]
/// ([`WebSocket::handshake_headers`], M3-47).
///
/// # Errors
///
/// Returns [`Error::Network`] on transport failure, nonce
/// generation failure, an oversized/malformed response, or any
/// validation mismatch.
pub async fn perform_handshake<S: WebSocketStream + 'static>(
    stream: S,
    host_header: &str,
    path: &str,
    origin: Option<&str>,
) -> Result<WebSocket> {
    let key = generate_client_key()?;
    let target = if path.starts_with('/') {
        path.to_string()
    } else {
        format!("/{path}")
    };
    let mut request = format!(
        "GET {target} HTTP/1.1\r\n\
         Host: {host_header}\r\n\
         Upgrade: websocket\r\n\
         Connection: Upgrade\r\n\
         Sec-WebSocket-Key: {key}\r\n\
         Sec-WebSocket-Version: 13\r\n"
    );
    if let Some(origin) = origin {
        request.push_str(&format!("Origin: {origin}\r\n"));
    }
    request.push_str("\r\n");

    let mut buffered = BufReader::new(Box::new(stream) as Box<dyn WebSocketStream>);
    buffered
        .write_all(request.as_bytes())
        .await
        .map_err(|e| Error::Network(format!("WebSocket handshake send failed: {e}")))?;
    buffered
        .flush()
        .await
        .map_err(|e| Error::Network(format!("WebSocket handshake send failed: {e}")))?;

    // Read the status line and headers, bounded.
    let mut status_line = String::new();
    read_header_line(&mut buffered, &mut status_line).await?;
    if !status_line_contains_101(&status_line) {
        return Err(Error::Network(format!(
            "WebSocket handshake refused: status line {status_line:?}"
        )));
    }
    let expected_accept = compute_accept_key(&key);
    let mut saw_upgrade = false;
    let mut saw_connection = false;
    let mut saw_accept = false;
    // M3-47: collect every response header so the caller can
    // act on `Strict-Transport-Security` (and anything else a
    // future surface needs) instead of having the handshake
    // swallow them.
    let mut response_headers: Vec<(String, String)> = Vec::new();
    loop {
        let mut line = String::new();
        read_header_line(&mut buffered, &mut line).await?;
        if line.is_empty() {
            break;
        }
        let Some((name, value)) = line.split_once(':') else {
            return Err(Error::Network(format!(
                "WebSocket handshake: malformed header line {line:?}"
            )));
        };
        let name = name.trim().to_ascii_lowercase();
        let value = value.trim();
        response_headers.push((name.clone(), value.to_string()));
        match name.as_str() {
            "upgrade" => {
                saw_upgrade = value
                    .split(',')
                    .any(|v| v.trim().eq_ignore_ascii_case("websocket"))
            }
            "connection" => {
                saw_connection = value
                    .split(',')
                    .any(|v| v.trim().eq_ignore_ascii_case("upgrade"))
            }
            // `Sec-WebSocket-Accept` is base64 and therefore
            // case-sensitive (RFC 6455 §4.1): compare exactly.
            "sec-websocket-accept" => saw_accept = value == expected_accept,
            _ => {}
        }
    }
    if !saw_upgrade || !saw_connection || !saw_accept {
        return Err(Error::Network(format!(
            "WebSocket handshake invalid: upgrade={saw_upgrade} \
             connection={saw_connection} accept={saw_accept}"
        )));
    }
    // Any bytes the buffered reader already pulled past the
    // header terminator stay buffered in `buffered` and move
    // with it into the WebSocket.
    Ok(WebSocket {
        stream: buffered,
        fragmented: None,
        close_sent: false,
        handshake_headers: response_headers,
    })
}

fn status_line_contains_101(status_line: &str) -> bool {
    status_line
        .split_whitespace()
        .nth(1)
        .is_some_and(|code| code == "101")
}

async fn read_header_line(
    stream: &mut BufReader<Box<dyn WebSocketStream>>,
    out: &mut String,
) -> Result<()> {
    let mut raw = Vec::new();
    let n = stream
        .read_until(b'\n', &mut raw)
        .await
        .map_err(|e| Error::Network(format!("WebSocket handshake read failed: {e}")))?;
    if n == 0 {
        return Err(Error::Network(
            "WebSocket handshake: EOF before headers completed".to_string(),
        ));
    }
    if raw.len() > 64 * 1024 {
        return Err(Error::Network(
            "WebSocket handshake: header line too large".to_string(),
        ));
    }
    let text = String::from_utf8(raw)
        .map_err(|e| Error::Network(format!("WebSocket handshake: non-UTF8 header: {e}")))?;
    *out = text.trim_end_matches(['\r', '\n']).to_string();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::DuplexStream;

    /// Build a raw server-style (unmasked) frame.
    fn server_frame(fin: bool, opcode: u8, payload: &[u8]) -> Vec<u8> {
        let mut out = vec![(if fin { 0x80 } else { 0x00 }) | opcode];
        let len = payload.len();
        if len < 126 {
            out.push(len as u8);
        } else if len <= u16::MAX as usize {
            out.push(126);
            out.extend_from_slice(&(len as u16).to_be_bytes());
        } else {
            out.push(127);
            out.extend_from_slice(&(len as u64).to_be_bytes());
        }
        out.extend_from_slice(payload);
        out
    }

    /// Parse one client-style (masked) frame raw off a duplex end.
    async fn read_client_frame(stream: &mut DuplexStream) -> (u8, Vec<u8>) {
        let mut head = [0u8; 2];
        stream.read_exact(&mut head).await.expect("head");
        assert!(head[1] & 0x80 != 0, "client frames must be masked");
        let opcode = head[0] & 0x0f;
        let len7 = head[1] & 0x7f;
        let len: usize = match len7 {
            126 => {
                let mut ext = [0u8; 2];
                stream.read_exact(&mut ext).await.expect("ext");
                u16::from_be_bytes(ext) as usize
            }
            127 => {
                let mut ext = [0u8; 8];
                stream.read_exact(&mut ext).await.expect("ext");
                u64::from_be_bytes(ext) as usize
            }
            n => n as usize,
        };
        let mut mask = [0u8; 4];
        stream.read_exact(&mut mask).await.expect("mask");
        let mut payload = vec![0u8; len];
        stream.read_exact(&mut payload).await.expect("payload");
        for (i, b) in payload.iter_mut().enumerate() {
            *b ^= mask[i % 4];
        }
        (opcode, payload)
    }

    #[test]
    fn rfc6455_accept_key_vector() {
        // RFC 6455 §1.3 worked example.
        assert_eq!(
            compute_accept_key("dGhlIHNhbXBsZSBub25jZQ=="),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
    }

    #[tokio::test]
    async fn generated_key_shape() {
        let key = generate_client_key().expect("key");
        assert_eq!(key.len(), 24);
        assert!(key.ends_with("=="));
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(&key)
            .expect("base64");
        assert_eq!(decoded.len(), 16);
        assert_ne!(
            generate_client_key().unwrap(),
            generate_client_key().unwrap()
        );
    }

    #[tokio::test]
    async fn send_text_is_masked_and_parses() {
        let (client_end, mut server_end) = tokio::io::duplex(4096);
        let mut ws = WebSocket::from_stream(client_end);
        ws.send_text("hello").await.expect("send");
        let (opcode, payload) = read_client_frame(&mut server_end).await;
        assert_eq!(opcode, 1);
        assert_eq!(payload, b"hello");
    }

    #[tokio::test]
    async fn send_binary_extended_length() {
        let (client_end, mut server_end) = tokio::io::duplex(8192);
        let mut ws = WebSocket::from_stream(client_end);
        let data = vec![0xABu8; 300];
        ws.send_binary(&data).await.expect("send");
        let (opcode, payload) = read_client_frame(&mut server_end).await;
        assert_eq!(opcode, 2);
        assert_eq!(payload, data);
    }

    #[tokio::test]
    async fn recv_text_binary_and_fragmented() {
        let (client_end, mut server_end) = tokio::io::duplex(4096);
        let mut ws = WebSocket::from_stream(client_end);
        server_end
            .write_all(&server_frame(true, 1, b"one"))
            .await
            .unwrap();
        assert_eq!(
            ws.recv().await.unwrap(),
            Some(WebSocketMessage::Text("one".into()))
        );

        server_end
            .write_all(&server_frame(true, 2, &[1, 2, 3]))
            .await
            .unwrap();
        assert_eq!(
            ws.recv().await.unwrap(),
            Some(WebSocketMessage::Binary(vec![1, 2, 3]))
        );

        // Fragmented text: fin=0 text "hel" + fin=1 continuation "lo".
        let mut wire = server_frame(false, 1, b"hel");
        wire.extend(server_frame(true, 0, b"lo"));
        server_end.write_all(&wire).await.unwrap();
        assert_eq!(
            ws.recv().await.unwrap(),
            Some(WebSocketMessage::Text("hello".into()))
        );
    }

    #[tokio::test]
    async fn ping_is_answered_with_pong() {
        let (client_end, mut server_end) = tokio::io::duplex(4096);
        let mut ws = WebSocket::from_stream(client_end);
        server_end
            .write_all(&server_frame(true, 9, b"pi"))
            .await
            .unwrap();
        assert_eq!(
            ws.recv().await.unwrap(),
            Some(WebSocketMessage::Ping(b"pi".to_vec()))
        );
        let (opcode, payload) = read_client_frame(&mut server_end).await;
        assert_eq!(opcode, 10);
        assert_eq!(payload, b"pi");
    }

    #[tokio::test]
    async fn close_frame_parsed_and_echoed() {
        let (client_end, mut server_end) = tokio::io::duplex(4096);
        let mut ws = WebSocket::from_stream(client_end);
        server_end
            .write_all(&server_frame(true, 8, &[0x03, 0xE8]))
            .await
            .unwrap();
        assert_eq!(
            ws.recv().await.unwrap(),
            Some(WebSocketMessage::Close(Some((1000, String::new()))))
        );
        let (opcode, _payload) = read_client_frame(&mut server_end).await;
        assert_eq!(opcode, 8);
        assert!(ws.is_closed());
    }

    #[tokio::test]
    async fn masked_server_frame_rejected() {
        let (client_end, mut server_end) = tokio::io::duplex(4096);
        let mut ws = WebSocket::from_stream(client_end);
        // Masked text frame "x" with mask 0.
        server_end
            .write_all(&[0x81, 0x81, 0, 0, 0, b'x'])
            .await
            .unwrap();
        assert!(ws.recv().await.is_err());
    }

    #[tokio::test]
    async fn stray_continuation_rejected() {
        let (client_end, mut server_end) = tokio::io::duplex(4096);
        let mut ws = WebSocket::from_stream(client_end);
        server_end
            .write_all(&server_frame(true, 0, b"x"))
            .await
            .unwrap();
        assert!(ws.recv().await.is_err());
    }

    #[tokio::test]
    async fn clean_eof_is_none() {
        let (client_end, server_end) = tokio::io::duplex(4096);
        drop(server_end);
        let mut ws = WebSocket::from_stream(client_end);
        assert_eq!(ws.recv().await.unwrap(), None);
    }

    #[tokio::test]
    async fn oversized_ping_rejected() {
        let (client_end, _server_end) = tokio::io::duplex(4096);
        let mut ws = WebSocket::from_stream(client_end);
        assert!(ws.send_ping(&[0u8; 126]).await.is_err());
    }

    #[tokio::test]
    async fn handshake_rejects_non_101() {
        let (client_end, mut server_end) = tokio::io::duplex(4096);
        let handle = tokio::spawn(async move {
            let mut buf = [0u8; 4096];
            let _ = server_end.read(&mut buf).await;
            let _ = server_end
                .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n")
                .await;
        });
        let result = perform_handshake(client_end, "127.0.0.1", "/", None).await;
        assert!(result.is_err());
        let _ = handle.await;
    }

    #[tokio::test]
    async fn handshake_succeeds_with_valid_101() {
        let (client_end, mut server_end) = tokio::io::duplex(8192);
        let handle = tokio::spawn(async move {
            let mut raw = Vec::new();
            let mut byte = [0u8; 1];
            // Read until header terminator.
            while !raw.ends_with(b"\r\n\r\n") {
                server_end.read_exact(&mut byte).await.expect("read req");
                raw.push(byte[0]);
            }
            let text = String::from_utf8(raw).expect("utf8 request");
            let key = text
                .lines()
                .find_map(|l| {
                    let (name, value) = l.split_once(':')?;
                    if name.trim().eq_ignore_ascii_case("sec-websocket-key") {
                        Some(value.trim().to_string())
                    } else {
                        None
                    }
                })
                .expect("client key present");
            let accept = compute_accept_key(&key);
            let response = format!(
                "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
            );
            server_end
                .write_all(response.as_bytes())
                .await
                .expect("write 101");
            server_end
                .write_all(&server_frame(true, 1, b"hi"))
                .await
                .expect("write frame");
            server_end
        });
        let mut ws = perform_handshake(client_end, "127.0.0.1", "/chat", None)
            .await
            .expect("handshake");
        assert_eq!(
            ws.recv().await.unwrap(),
            Some(WebSocketMessage::Text("hi".into()))
        );
        let _server_end = handle.await.expect("server task");
    }

    #[tokio::test]
    async fn handshake_surfaces_response_headers() {
        // M3-47: the 101 headers (lowercased, wire order,
        // duplicates kept) are available on the socket so the
        // client can record Strict-Transport-Security from a
        // wss handshake.
        let (client_end, mut server_end) = tokio::io::duplex(8192);
        let handle = tokio::spawn(async move {
            let mut raw = Vec::new();
            let mut byte = [0u8; 1];
            while !raw.ends_with(b"\r\n\r\n") {
                server_end.read_exact(&mut byte).await.expect("read req");
                raw.push(byte[0]);
            }
            let text = String::from_utf8(raw).expect("utf8 request");
            let key = text
                .lines()
                .find_map(|l| {
                    let (name, value) = l.split_once(':')?;
                    if name.trim().eq_ignore_ascii_case("sec-websocket-key") {
                        Some(value.trim().to_string())
                    } else {
                        None
                    }
                })
                .expect("client key present");
            let accept = compute_accept_key(&key);
            let response = format!(
                "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\nStrict-Transport-Security: max-age=31536000; includeSubDomains\r\nX-Trace: one\r\nX-Trace: two\r\n\r\n"
            );
            server_end
                .write_all(response.as_bytes())
                .await
                .expect("write 101");
            server_end
        });
        let ws = perform_handshake(client_end, "127.0.0.1", "/chat", None)
            .await
            .expect("handshake");
        let headers = ws.handshake_headers();
        assert!(
            headers.contains(&(
                "strict-transport-security".to_string(),
                "max-age=31536000; includeSubDomains".to_string()
            )),
            "STS header surfaced: {headers:?}"
        );
        assert_eq!(
            headers.iter().filter(|(name, _)| name == "x-trace").count(),
            2,
            "duplicate headers preserved: {headers:?}"
        );
        let _server_end = handle.await.expect("server task");
    }

    #[tokio::test]
    async fn handshake_sends_origin_when_supplied() {
        // M3-47 review round: `perform_handshake` with
        // `Some(origin)` puts that exact value on the wire;
        // removing the emission must fail here even before the
        // client-level `ws_origin` computation is exercised.
        let (client_end, mut server_end) = tokio::io::duplex(8192);
        let handle = tokio::spawn(async move {
            let mut raw = Vec::new();
            let mut byte = [0u8; 1];
            while !raw.ends_with(b"\r\n\r\n") {
                server_end.read_exact(&mut byte).await.expect("read req");
                raw.push(byte[0]);
            }
            let text = String::from_utf8(raw).expect("utf8 request");
            let origin = text
                .lines()
                .find_map(|l| {
                    let (name, value) = l.split_once(':')?;
                    if name.trim().eq_ignore_ascii_case("origin") {
                        Some(value.trim().to_string())
                    } else {
                        None
                    }
                })
                .expect("Origin header present");
            assert_eq!(origin, "http://example.com");
            let key = text
                .lines()
                .find_map(|l| {
                    let (name, value) = l.split_once(':')?;
                    if name.trim().eq_ignore_ascii_case("sec-websocket-key") {
                        Some(value.trim().to_string())
                    } else {
                        None
                    }
                })
                .expect("client key present");
            let accept = compute_accept_key(&key);
            let response = format!(
                "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
            );
            server_end
                .write_all(response.as_bytes())
                .await
                .expect("write 101");
            server_end
        });
        let _ws = perform_handshake(client_end, "127.0.0.1", "/chat", Some("http://example.com"))
            .await
            .expect("handshake");
        let _server_end = handle.await.expect("server task");
    }

    #[tokio::test]
    async fn split_halves_send_and_receive_independently() {
        // M3-90: the writer half sends while the reader half
        // receives, and a ping is delivered to the reader (not
        // auto-answered) so the host can pong through the
        // writer — the concurrency the renderer's page
        // WebSocket host is built on.
        let (client_end, mut server_end) = tokio::io::duplex(8192);
        let ws = WebSocket::from_stream(client_end);
        let (mut reader, mut writer) = ws.split();
        writer.send_text("out").await.expect("writer sends");
        let (opcode, payload) = read_client_frame(&mut server_end).await;
        assert_eq!(opcode, 1);
        assert_eq!(payload, b"out");

        server_end
            .write_all(&server_frame(true, 9, b"pi"))
            .await
            .unwrap();
        assert_eq!(
            reader.recv().await.unwrap(),
            Some(WebSocketMessage::Ping(b"pi".to_vec())),
            "ping surfaces on the reader half, unanswered"
        );
        writer.send_pong(b"pi").await.expect("writer pongs");
        let (opcode, payload) = read_client_frame(&mut server_end).await;
        assert_eq!(opcode, 10);
        assert_eq!(payload, b"pi");

        server_end
            .write_all(&server_frame(true, 1, b"in"))
            .await
            .unwrap();
        assert_eq!(
            reader.recv().await.unwrap(),
            Some(WebSocketMessage::Text("in".into()))
        );
        writer.close().await.expect("writer closes");
        let (opcode, payload) = read_client_frame(&mut server_end).await;
        assert_eq!(opcode, 8);
        assert_eq!(payload, &[0x03, 0xE8]);
    }

    #[tokio::test]
    async fn handshake_rejects_case_mismatched_accept() {
        // Base64 is case-sensitive: an accept value differing only
        // by letter case must not satisfy the RFC 6455 comparison.
        let (client_end, mut server_end) = tokio::io::duplex(8192);
        let handle = tokio::spawn(async move {
            let mut raw = Vec::new();
            let mut byte = [0u8; 1];
            while !raw.ends_with(b"\r\n\r\n") {
                server_end.read_exact(&mut byte).await.expect("read req");
                raw.push(byte[0]);
            }
            let text = String::from_utf8(raw).expect("utf8 request");
            let key = text
                .lines()
                .find_map(|l| {
                    let (name, value) = l.split_once(':')?;
                    if name.trim().eq_ignore_ascii_case("sec-websocket-key") {
                        Some(value.trim().to_string())
                    } else {
                        None
                    }
                })
                .expect("client key present");
            let accept = compute_accept_key(&key);
            let mut wrong_case = accept.into_bytes();
            let pos = wrong_case
                .iter()
                .position(|b| b.is_ascii_alphabetic())
                .expect("accept has a letter");
            wrong_case[pos] = if wrong_case[pos].is_ascii_lowercase() {
                wrong_case[pos].to_ascii_uppercase()
            } else {
                wrong_case[pos].to_ascii_lowercase()
            };
            let wrong_case = String::from_utf8(wrong_case).expect("utf8 accept");
            let response = format!(
                "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {wrong_case}\r\n\r\n"
            );
            server_end
                .write_all(response.as_bytes())
                .await
                .expect("write 101");
        });
        let result = perform_handshake(client_end, "127.0.0.1", "/chat", None).await;
        assert!(result.is_err());
        let _ = handle.await;
    }
}
