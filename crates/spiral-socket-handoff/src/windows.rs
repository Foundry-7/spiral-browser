//! Windows handoff: `WSADuplicateSocketW` into the receiver's
//! process, `WSASocketW(FROM_PROTOCOL_INFO)` on the other side.
//!
//! The crate's only `unsafe` lives here (ADR 0039). Each block is
//! one Winsock call on plain-data structures, with its invariant
//! stated beside it.

#![allow(unsafe_code)]

use std::io;
use std::net::TcpStream;
use std::os::windows::io::{AsRawSocket, FromRawSocket};
use std::sync::Once;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use windows_sys::Win32::Networking::WinSock::{
    WSADuplicateSocketW, WSAGetLastError, WSASocketW, WSAStartup, INVALID_SOCKET, IPPROTO_TCP,
    SOCK_STREAM, WSADATA, WSAPROTOCOL_INFOW, WSA_FLAG_NO_HANDLE_INHERIT, WSA_FLAG_OVERLAPPED,
};

use crate::{
    ack_header, decode_header, encode_header, protocol, Header, Received, Unacked, HEADER_LEN,
};

/// `FROM_PROTOCOL_INFO`: take family, type and protocol from the
/// supplied `WSAPROTOCOL_INFOW`.
const FROM_PROTOCOL_INFO: i32 = -1;

/// Serialised size of one `WSAPROTOCOL_INFOW` (628 bytes).
const INFO_LEN: usize = std::mem::size_of::<WSAPROTOCOL_INFOW>();

trait Duplex: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Duplex for T {}

/// A framed channel that can carry connected sockets.
pub struct HandoffChannel {
    stream: Box<dyn Duplex>,
    target_pid: Option<u32>,
    unacked: Unacked,
}

impl HandoffChannel {
    /// Wrap a connected byte stream (in production, the renderer's
    /// broker named pipe).
    ///
    /// `target_pid` is the process that will receive sockets sent
    /// on this channel. The browser must take it from a trusted
    /// source (the sandbox launcher's ready report), never from the
    /// peer. A receive-only side passes `None`; sending a socket
    /// without a target pid is refused.
    pub fn new<S>(stream: S, target_pid: Option<u32>) -> Self
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        Self {
            stream: Box::new(stream),
            target_pid,
            unacked: Unacked::default(),
        }
    }

    /// Sockets sent on this channel that the peer has not yet
    /// acknowledged (the sender holds a duplicate of each).
    pub fn unacknowledged(&self) -> usize {
        self.unacked.0.len()
    }

    /// Send one frame, attaching `socket` when given. The channel
    /// holds its own duplicate until the peer acknowledges, so the
    /// caller may drop its descriptor straight away; it must never
    /// register events on it (duplicated descriptors share one
    /// socket's event registration).
    ///
    /// # Errors
    ///
    /// Oversized payloads, a socket with no target pid,
    /// [`crate::MAX_UNACKED`] sockets awaiting acknowledgement
    /// (`WouldBlock`), duplication failure, and transport errors.
    pub async fn send(&mut self, payload: &[u8], socket: Option<&TcpStream>) -> io::Result<()> {
        let header = encode_header(payload.len(), socket.is_some())?;
        let mut frame = Vec::with_capacity(HEADER_LEN + payload.len() + INFO_LEN);
        frame.extend_from_slice(&header);
        frame.extend_from_slice(payload);
        if let Some(sock) = socket {
            let pid = self.target_pid.ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "cannot hand over a socket: channel has no target process id",
                )
            })?;
            frame.extend_from_slice(&duplicate_for(sock, pid)?);
            self.unacked.hold(sock)?;
        }
        let written = self.write_frame(&frame).await;
        if written.is_err() && socket.is_some() {
            self.unacked.unhold_last();
        }
        written
    }

    async fn write_frame(&mut self, frame: &[u8]) -> io::Result<()> {
        self.stream.write_all(frame).await?;
        self.stream.flush().await
    }

    /// Receive the next frame. `Ok(None)` is a clean end of stream
    /// at a frame boundary.
    ///
    /// # Errors
    ///
    /// Malformed frames, a protocol-info record that is not a TCP
    /// stream socket, adoption failure, and transport errors.
    pub async fn recv(&mut self) -> io::Result<Option<Received>> {
        loop {
            let mut header = [0u8; HEADER_LEN];
            let first = self.stream.read(&mut header).await?;
            if first == 0 {
                return Ok(None);
            }
            if first < HEADER_LEN {
                self.stream.read_exact(&mut header[first..]).await?;
            }
            match decode_header(&header)? {
                Header::Ack => self.unacked.release()?,
                Header::Data { len, socket } => return self.read_data(len, socket).await.map(Some),
            }
        }
    }

    async fn read_data(&mut self, len: usize, with_socket: bool) -> io::Result<Received> {
        let mut payload = vec![0u8; len];
        self.stream.read_exact(&mut payload).await?;
        let socket = if with_socket {
            let mut info = [0u8; INFO_LEN];
            self.stream.read_exact(&mut info).await?;
            let socket = adopt(&info)?;
            // We hold the socket now: let the sender drop its
            // duplicate.
            self.write_frame(&ack_header()).await?;
            Some(socket)
        } else {
            None
        };
        Ok(Received { payload, socket })
    }
}

fn last_error(call: &str) -> io::Error {
    // SAFETY: reads the calling thread's last Winsock error.
    let code = unsafe { WSAGetLastError() };
    io::Error::new(
        io::Error::from_raw_os_error(code).kind(),
        format!("{call} failed: WSA error {code}"),
    )
}

/// Winsock must be started in a process before `WSASocketW`. std
/// starts it lazily on first socket use, which a renderer with no
/// network access may never make, so start it here (reference
/// counted; never cleaned up, as std does).
fn ensure_winsock() -> io::Result<()> {
    static START: Once = Once::new();
    let mut rc = 0;
    START.call_once(|| {
        // SAFETY: WSADATA is a plain out-parameter for this call.
        let mut data: WSADATA = unsafe { std::mem::zeroed() };
        // SAFETY: version 2.2 request with a valid out-pointer.
        rc = unsafe { WSAStartup(0x0202, &mut data) };
    });
    if rc != 0 {
        return Err(io::Error::other(format!("WSAStartup failed: {rc}")));
    }
    Ok(())
}

/// Duplicate `stream` for process `pid`, returning the serialised
/// `WSAPROTOCOL_INFOW` (single use by that process).
fn duplicate_for(stream: &TcpStream, pid: u32) -> io::Result<[u8; INFO_LEN]> {
    // SAFETY: a zeroed WSAPROTOCOL_INFOW is a valid out-parameter.
    let mut info: WSAPROTOCOL_INFOW = unsafe { std::mem::zeroed() };
    // SAFETY: `stream` keeps the socket open for the call and
    // `info` is a valid, writable out-parameter.
    let rc = unsafe { WSADuplicateSocketW(stream.as_raw_socket() as usize, pid, &mut info) };
    if rc != 0 {
        return Err(last_error("WSADuplicateSocketW"));
    }
    let mut out = [0u8; INFO_LEN];
    // SAFETY: `info` is a fully initialised plain-data struct of
    // exactly INFO_LEN bytes; viewing it as bytes is sound.
    let bytes = unsafe {
        std::slice::from_raw_parts((&info as *const WSAPROTOCOL_INFOW).cast::<u8>(), INFO_LEN)
    };
    out.copy_from_slice(bytes);
    Ok(out)
}

/// Rebuild a socket duplicated for this process.
fn adopt(bytes: &[u8; INFO_LEN]) -> io::Result<TcpStream> {
    // SAFETY: WSAPROTOCOL_INFOW is plain data valid for any bit
    // pattern; read_unaligned copes with the byte array's alignment.
    let info: WSAPROTOCOL_INFOW = unsafe { std::ptr::read_unaligned(bytes.as_ptr().cast()) };
    if info.iSocketType != SOCK_STREAM || info.iProtocol != IPPROTO_TCP {
        return Err(protocol(format!(
            "handed-over socket is not TCP (type {}, protocol {})",
            info.iSocketType, info.iProtocol
        )));
    }
    ensure_winsock()?;
    // SAFETY: `info` is a protocol-info record for this process;
    // WSA_FLAG_OVERLAPPED is required for tokio/mio's AFD polling.
    let raw = unsafe {
        WSASocketW(
            FROM_PROTOCOL_INFO,
            FROM_PROTOCOL_INFO,
            FROM_PROTOCOL_INFO,
            &info,
            0,
            WSA_FLAG_OVERLAPPED | WSA_FLAG_NO_HANDLE_INHERIT,
        )
    };
    if raw == INVALID_SOCKET {
        return Err(last_error("WSASocketW(FROM_PROTOCOL_INFO)"));
    }
    // SAFETY: `raw` is a fresh, valid socket owned by nothing else;
    // the TcpStream takes ownership and closes it on drop.
    Ok(unsafe { TcpStream::from_raw_socket(raw as u64) })
}
