//! `spiral-socket-handoff` — hand a connected TCP socket from the
//! browser process to a sandboxed renderer (ADR 0039, M3-34).
//!
//! The browser dials every renderer connection itself and passes
//! the **connected** socket over a dedicated channel; the renderer
//! keeps TLS, HTTP and WebSockets over it. Measured in
//! `docs/research/2026-12-renderer-socket-broker.md`: a socket
//! connected outside the sandbox keeps working inside it on all
//! three platforms (on Windows, WFP attributes the flow to the
//! process that connected, so the AppContainer loopback block
//! never applies).
//!
//! A [`HandoffChannel`] carries frames of up to
//! [`MAX_PAYLOAD`] bytes, each optionally carrying one socket:
//!
//! ```text
//! u32 LE payload length | u8 flags | payload
//! flags: 0x01 socket attached, 0x02 acknowledgement (no payload)
//! ```
//!
//! - **Unix:** the socket travels as `SCM_RIGHTS` ancillary data on
//!   the frame's first segment, over a unix stream used for nothing
//!   else and read only with `recvmsg` (a plain `read()` silently
//!   discards passed descriptors). Truncated control data is a
//!   protocol error. Safe code throughout, via `rustix`.
//! - **Windows:** `WSADuplicateSocketW` into the receiver's process
//!   id (the sender must know it from a trusted source — the
//!   browser takes it from the sandbox launcher, never from the
//!   renderer); the `WSAPROTOCOL_INFOW` follows the payload and the
//!   receiver rebuilds the socket with `WSASocketW`. This module is
//!   the crate's only `unsafe` (ADR 0039 designates the crate as a
//!   Win32 FFI holder beside `spiral-sandbox-winlaunch`).
//!
//! **Acknowledged handoff.** The sender keeps its own duplicate of
//! every socket it sends until the receiver acknowledges taking it
//! (the receiver's [`HandoffChannel::recv`] sends the ack
//! automatically; the sender's `recv` consumes acks without
//! returning them). The caller may drop its descriptor right after
//! `send`. This is not optional: measured on macOS (M3-34), a TCP
//! socket whose only reference is in flight in a unix socket can be
//! flushed by the kernel's in-flight-descriptor garbage collection
//! when any other unix socket closes concurrently, and the receiver
//! then gets a socket that reads EOF at once (about 1 run in 16
//! under parallel load; 0 in 300 once the sender held a reference).
//! At most [`MAX_UNACKED`] sockets may await acknowledgement.

#![deny(unsafe_code)]

use std::io;

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub use unix::HandoffChannel;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::HandoffChannel;

/// Largest payload one frame may carry. Broker messages are small
/// (host, port, ids); the bound keeps a hostile peer from making
/// the receiver allocate against its header.
pub const MAX_PAYLOAD: usize = 64 * 1024;

/// Frame header length: `u32` payload length plus a flags byte.
const HEADER_LEN: usize = 5;

/// Flags bit: a socket accompanies this frame.
const FLAG_SOCKET: u8 = 0x01;

/// Flags value: acknowledgement of the oldest unacknowledged
/// socket (zero-length payload).
const FLAG_ACK: u8 = 0x02;

/// Sockets a sender may hold awaiting acknowledgement. A receiver
/// that stops acknowledging cannot make the sender hoard
/// descriptors past this.
pub const MAX_UNACKED: usize = 64;

/// A decoded frame header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Header {
    /// Payload of `len` bytes, optionally with a socket.
    Data { len: usize, socket: bool },
    /// The peer took the oldest socket we sent.
    Ack,
}

/// The sender's duplicates of sockets in flight, oldest first.
#[derive(Debug, Default)]
struct Unacked(std::collections::VecDeque<std::net::TcpStream>);

impl Unacked {
    /// Hold a duplicate of `socket` (before it is sent).
    fn hold(&mut self, socket: &std::net::TcpStream) -> io::Result<()> {
        if self.0.len() >= MAX_UNACKED {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                format!("{MAX_UNACKED} handed-over sockets await acknowledgement"),
            ));
        }
        self.0.push_back(socket.try_clone()?);
        Ok(())
    }

    /// The last held socket was not sent after all.
    fn unhold_last(&mut self) {
        self.0.pop_back();
    }

    /// The peer acknowledged the oldest socket: drop our duplicate.
    fn release(&mut self) -> io::Result<()> {
        self.0
            .pop_front()
            .map(drop)
            .ok_or_else(|| protocol("acknowledgement with no socket awaiting one".to_string()))
    }
}

fn ack_header() -> [u8; HEADER_LEN] {
    [0, 0, 0, 0, FLAG_ACK]
}

/// One received frame: the payload and, when the sender attached
/// one, the connected socket.
#[derive(Debug)]
pub struct Received {
    /// Frame payload.
    pub payload: Vec<u8>,
    /// The handed-over socket, if the frame carried one.
    pub socket: Option<std::net::TcpStream>,
}

fn encode_header(payload_len: usize, with_socket: bool) -> io::Result<[u8; HEADER_LEN]> {
    if payload_len > MAX_PAYLOAD {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("handoff payload is {payload_len} bytes, over the {MAX_PAYLOAD}-byte limit"),
        ));
    }
    let len = u32::try_from(payload_len)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "payload length overflow"))?;
    let mut header = [0u8; HEADER_LEN];
    header[..4].copy_from_slice(&len.to_le_bytes());
    header[4] = if with_socket { FLAG_SOCKET } else { 0 };
    Ok(header)
}

/// Decode and validate a frame header.
fn decode_header(header: &[u8]) -> io::Result<Header> {
    let len = u32::from_le_bytes([header[0], header[1], header[2], header[3]]) as usize;
    if len > MAX_PAYLOAD {
        return Err(protocol(format!(
            "frame announces {len} bytes, over the {MAX_PAYLOAD}-byte limit"
        )));
    }
    match header[4] {
        0 => Ok(Header::Data { len, socket: false }),
        FLAG_SOCKET => Ok(Header::Data { len, socket: true }),
        FLAG_ACK if len == 0 => Ok(Header::Ack),
        FLAG_ACK => Err(protocol(format!(
            "acknowledgement carries {len} payload bytes"
        ))),
        other => Err(protocol(format!("unknown frame flags {other:#04x}"))),
    }
}

fn protocol(message: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_round_trips() {
        let header = encode_header(1234, true).unwrap();
        assert_eq!(
            decode_header(&header).unwrap(),
            Header::Data {
                len: 1234,
                socket: true
            }
        );
        let header = encode_header(0, false).unwrap();
        assert_eq!(
            decode_header(&header).unwrap(),
            Header::Data {
                len: 0,
                socket: false
            }
        );
        assert_eq!(decode_header(&ack_header()).unwrap(), Header::Ack);
    }

    #[test]
    fn oversized_payload_is_refused_both_ways() {
        assert!(encode_header(MAX_PAYLOAD + 1, false).is_err());
        let mut header = encode_header(0, false).unwrap();
        header[..4].copy_from_slice(&((MAX_PAYLOAD as u32) + 1).to_le_bytes());
        assert_eq!(
            decode_header(&header).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }

    #[test]
    fn ack_with_payload_is_refused() {
        let mut header = ack_header();
        header[0] = 1;
        assert!(decode_header(&header).is_err());
        assert!(Unacked::default().release().is_err());
    }

    #[test]
    fn unknown_flags_are_refused() {
        let mut header = encode_header(3, false).unwrap();
        header[4] = 0x80;
        assert_eq!(
            decode_header(&header).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }
}
