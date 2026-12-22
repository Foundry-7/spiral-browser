//! Unix handoff: `SCM_RIGHTS` over a dedicated unix stream.

use std::collections::VecDeque;
use std::io::{self, IoSlice, IoSliceMut};
use std::mem::MaybeUninit;
use std::net::TcpStream;
use std::os::fd::{AsFd, OwnedFd};

use rustix::net::{
    recvmsg, sendmsg, sockopt, RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, ReturnFlags,
    SendAncillaryBuffer, SendAncillaryMessage, SendFlags, SocketType,
};
use tokio::io::Interest;
use tokio::net::UnixStream;

use crate::{
    ack_header, decode_header, encode_header, protocol, Header, Received, Unacked, HEADER_LEN,
    MAX_UNACKED,
};

/// Descriptors that may wait for their frames. A conforming sender
/// never has more than [`MAX_UNACKED`] outstanding; more means the
/// peer is sending sockets the framing never claims.
const MAX_QUEUED_FDS: usize = MAX_UNACKED;

/// Control space per `recvmsg`, sized for every outstanding frame
/// with its own one-descriptor message. macOS was measured to
/// return one such message per read, but nothing portable promises
/// that, and truncation (`MSG_CTRUNC`) is fatal to the channel.
const RECV_CONTROL_LEN: usize = MAX_UNACKED * rustix::cmsg_space!(ScmRights(1));

/// A framed channel that can carry connected sockets.
pub struct HandoffChannel {
    stream: UnixStream,
    rx: Vec<u8>,
    fds: VecDeque<OwnedFd>,
    unacked: Unacked,
}

impl HandoffChannel {
    /// Wrap a connected unix stream. Use it for handoff frames only:
    /// any other reader on the same stream would discard sockets.
    pub fn new(stream: UnixStream) -> Self {
        Self {
            stream,
            rx: Vec::new(),
            fds: VecDeque::new(),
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
    /// caller may drop its descriptor straight away.
    ///
    /// # Errors
    ///
    /// Oversized payloads, [`crate::MAX_UNACKED`] sockets already
    /// awaiting acknowledgement (`WouldBlock`), and transport errors.
    pub async fn send(&mut self, payload: &[u8], socket: Option<&TcpStream>) -> io::Result<()> {
        let header = encode_header(payload.len(), socket.is_some())?;
        let mut frame = Vec::with_capacity(HEADER_LEN + payload.len());
        frame.extend_from_slice(&header);
        frame.extend_from_slice(payload);
        if let Some(sock) = socket {
            self.unacked.hold(sock)?;
        }
        let written = self.write_frame(&frame, socket).await;
        if written.is_err() && socket.is_some() {
            self.unacked.unhold_last();
        }
        written
    }

    async fn write_frame(&self, frame: &[u8], socket: Option<&TcpStream>) -> io::Result<()> {
        let mut sent = 0;
        while sent < frame.len() {
            // The descriptor rides the first segment only, so it
            // arrives no later than the header that announces it.
            let attach = if sent == 0 { socket } else { None };
            let rest = &frame[sent..];
            let n = self
                .stream
                .async_io(Interest::WRITABLE, || {
                    let iov = [IoSlice::new(rest)];
                    let fds: Vec<_> = attach.iter().map(|sock| sock.as_fd()).collect();
                    let mut space =
                        [MaybeUninit::<u8>::uninit(); rustix::cmsg_space!(ScmRights(1))];
                    let mut control = SendAncillaryBuffer::new(&mut space);
                    if !fds.is_empty() && !control.push(SendAncillaryMessage::ScmRights(&fds)) {
                        return Err(io::Error::other("control buffer too small"));
                    }
                    sendmsg(&self.stream, &iov, &mut control, SendFlags::empty())
                        .map_err(io::Error::from)
                })
                .await?;
            if n == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::WriteZero,
                    "handoff channel closed mid-frame",
                ));
            }
            sent += n;
        }
        Ok(())
    }

    /// Receive the next frame. `Ok(None)` is a clean end of stream
    /// at a frame boundary.
    ///
    /// # Errors
    ///
    /// Malformed frames, truncated control data, a frame announcing
    /// a socket that never arrived, a passed descriptor that is not
    /// a stream socket, and transport errors.
    pub async fn recv(&mut self) -> io::Result<Option<Received>> {
        loop {
            match self.take_frame()? {
                Some(Taken::Ack) => {
                    self.unacked.release()?;
                    continue;
                }
                Some(Taken::Data(frame)) => {
                    if frame.socket.is_some() {
                        // We hold the socket now: let the sender
                        // drop its duplicate.
                        self.write_frame(&ack_header(), None).await?;
                    }
                    return Ok(Some(frame));
                }
                None => {}
            }
            let mut buf = [0u8; 8192];
            let (n, fds) = self
                .stream
                .async_io(Interest::READABLE, || {
                    let mut space = [MaybeUninit::<u8>::uninit(); RECV_CONTROL_LEN];
                    let mut control = RecvAncillaryBuffer::new(&mut space);
                    let mut iov = [IoSliceMut::new(&mut buf)];
                    let msg = recvmsg(&self.stream, &mut iov, &mut control, recv_flags())
                        .map_err(io::Error::from)?;
                    let mut fds = Vec::new();
                    for message in control.drain() {
                        if let RecvAncillaryMessage::ScmRights(received) = message {
                            fds.extend(received);
                        }
                    }
                    if msg.flags.contains(ReturnFlags::CTRUNC) {
                        // `fds` drops here, closing whatever did arrive.
                        return Err(protocol(
                            "handoff control data truncated (descriptors lost)".to_string(),
                        ));
                    }
                    Ok((msg.bytes, fds))
                })
                .await?;
            for fd in fds {
                if self.fds.len() >= MAX_QUEUED_FDS {
                    return Err(protocol("too many unclaimed descriptors".to_string()));
                }
                // Linux sets close-on-exec atomically via
                // MSG_CMSG_CLOEXEC; macOS has no such flag, so set
                // it here (the renderer never forks between).
                #[cfg(not(any(target_os = "linux", target_os = "android")))]
                rustix::io::fcntl_setfd(&fd, rustix::io::FdFlags::CLOEXEC)
                    .map_err(io::Error::from)?;
                self.fds.push_back(fd);
            }
            if n == 0 {
                if self.rx.is_empty() {
                    return Ok(None);
                }
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "handoff channel closed mid-frame",
                ));
            }
            self.rx.extend_from_slice(&buf[..n]);
        }
    }

    fn take_frame(&mut self) -> io::Result<Option<Taken>> {
        if self.rx.len() < HEADER_LEN {
            return Ok(None);
        }
        let (len, with_socket) = match decode_header(&self.rx[..HEADER_LEN])? {
            Header::Ack => {
                self.rx.drain(..HEADER_LEN);
                return Ok(Some(Taken::Ack));
            }
            Header::Data { len, socket } => (len, socket),
        };
        if self.rx.len() < HEADER_LEN + len {
            return Ok(None);
        }
        let payload = self.rx[HEADER_LEN..HEADER_LEN + len].to_vec();
        self.rx.drain(..HEADER_LEN + len);
        let socket = if with_socket {
            let fd = self.fds.pop_front().ok_or_else(|| {
                protocol("frame announced a socket but no descriptor arrived".to_string())
            })?;
            Some(into_tcp_stream(fd)?)
        } else {
            None
        };
        Ok(Some(Taken::Data(Received { payload, socket })))
    }
}

/// What [`HandoffChannel::take_frame`] parsed.
enum Taken {
    Ack,
    Data(Received),
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn recv_flags() -> RecvFlags {
    RecvFlags::CMSG_CLOEXEC
}

#[cfg(not(any(target_os = "linux", target_os = "android")))]
fn recv_flags() -> RecvFlags {
    RecvFlags::empty()
}

/// Accept a passed descriptor only if it is a stream socket.
fn into_tcp_stream(fd: OwnedFd) -> io::Result<TcpStream> {
    let kind = sockopt::socket_type(&fd).map_err(io::Error::from)?;
    if kind != SocketType::STREAM {
        return Err(protocol(format!(
            "passed descriptor is not a stream socket ({kind:?})"
        )));
    }
    let local = rustix::net::getsockname(&fd).map_err(io::Error::from)?;
    let family = local.address_family();
    if family != rustix::net::AddressFamily::INET && family != rustix::net::AddressFamily::INET6 {
        return Err(protocol(format!(
            "passed descriptor is not a TCP/IP socket ({family:?})"
        )));
    }
    Ok(TcpStream::from(fd))
}
