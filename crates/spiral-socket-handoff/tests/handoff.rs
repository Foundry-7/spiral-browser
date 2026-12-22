//! In-process handoff tests (M3-34 slice 1): a socket connected by
//! one side of a [`HandoffChannel`] is used by the other side for
//! plain TCP, TLS and IPv6 loopback, frames with and without
//! sockets interleave in order, and malformed input is refused.
//! On Windows the socket is duplicated into this same process,
//! exercising the real `WSADuplicateSocketW` / `WSASocketW` path.

use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::time::Duration;

use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName};
use spiral_socket_handoff::{HandoffChannel, Received, MAX_PAYLOAD, MAX_UNACKED};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// A connected channel pair: (browser side, renderer side).
fn channel_pair() -> (HandoffChannel, HandoffChannel) {
    #[cfg(unix)]
    {
        let (a, b) = tokio::net::UnixStream::pair().expect("unix pair");
        (HandoffChannel::new(a), HandoffChannel::new(b))
    }
    #[cfg(windows)]
    {
        let (a, b) = tokio::io::duplex(256 * 1024);
        (
            HandoffChannel::new(a, Some(std::process::id())),
            HandoffChannel::new(b, None),
        )
    }
}

/// Echo server on `addr`; each connection is greeted with
/// `conn:<n>\n` (n counts accepted connections from 1), then
/// every read is echoed back prefixed `echo:`.
fn echo_server(addr: &str) -> std::io::Result<SocketAddr> {
    let listener = TcpListener::bind(addr)?;
    let local = listener.local_addr()?;
    std::thread::spawn(move || {
        for (n, conn) in listener.incoming().enumerate() {
            let Ok(mut conn) = conn else { continue };
            std::thread::spawn(move || {
                use std::io::{Read, Write};
                let _ = conn.write_all(format!("conn:{}\n", n + 1).as_bytes());
                let mut buf = [0u8; 1024];
                while let Ok(read) = conn.read(&mut buf) {
                    if read == 0 {
                        break;
                    }
                    let mut reply = b"echo:".to_vec();
                    reply.extend_from_slice(&buf[..read]);
                    if conn.write_all(&reply).is_err() {
                        break;
                    }
                }
            });
        }
    });
    Ok(local)
}

fn adopt(received: Received) -> tokio::net::TcpStream {
    let socket = received.socket.expect("frame carried a socket");
    socket.set_nonblocking(true).expect("nonblocking");
    tokio::net::TcpStream::from_std(socket).expect("tokio adopts the socket")
}

async fn read_some(stream: &mut tokio::net::TcpStream) -> String {
    let mut buf = [0u8; 256];
    let n = tokio::time::timeout(Duration::from_secs(10), stream.read(&mut buf))
        .await
        .expect("read within 10s")
        .expect("read ok");
    String::from_utf8_lossy(&buf[..n]).to_string()
}

#[tokio::test]
async fn handed_over_socket_round_trips_after_sender_drops_its_copy() {
    let addr = echo_server("127.0.0.1:0").unwrap();
    let (mut browser, mut renderer) = channel_pair();

    let conn = TcpStream::connect(addr).unwrap();
    browser.send(b"connected", Some(&conn)).await.unwrap();
    drop(conn); // the broker closes its descriptor straight away

    let received = renderer.recv().await.unwrap().expect("a frame");
    assert_eq!(received.payload, b"connected");
    let mut stream = adopt(received);
    assert_eq!(read_some(&mut stream).await, "conn:1\n");
    stream.write_all(b"ping").await.unwrap();
    assert_eq!(read_some(&mut stream).await, "echo:ping");
}

#[tokio::test]
async fn frames_with_and_without_sockets_stay_in_order() {
    let addr = echo_server("127.0.0.1:0").unwrap();
    let (mut browser, mut renderer) = channel_pair();

    browser.send(b"one", None).await.unwrap();
    let first = TcpStream::connect(addr).unwrap();
    // Wait for the greeting's accept order to be fixed before the
    // second connect, so conn numbers map to send order.
    std::thread::sleep(Duration::from_millis(50));
    browser.send(b"two", Some(&first)).await.unwrap();
    browser.send(b"three", None).await.unwrap();
    let second = TcpStream::connect(addr).unwrap();
    browser.send(b"four", Some(&second)).await.unwrap();
    drop((first, second));

    let one = renderer.recv().await.unwrap().unwrap();
    assert_eq!(
        (one.payload.as_slice(), one.socket.is_none()),
        (&b"one"[..], true)
    );
    let two = renderer.recv().await.unwrap().unwrap();
    assert_eq!(two.payload, b"two");
    let mut s1 = adopt(two);
    let three = renderer.recv().await.unwrap().unwrap();
    assert_eq!(
        (three.payload.as_slice(), three.socket.is_none()),
        (&b"three"[..], true)
    );
    let four = renderer.recv().await.unwrap().unwrap();
    assert_eq!(four.payload, b"four");
    let mut s2 = adopt(four);

    assert_eq!(read_some(&mut s1).await, "conn:1\n");
    assert_eq!(read_some(&mut s2).await, "conn:2\n");
}

/// Every socket the protocol allows outstanding may be sent before
/// the receiver reads at all; none may be lost to truncation.
#[tokio::test]
async fn a_full_burst_of_unread_sockets_all_arrive() {
    let addr = echo_server("127.0.0.1:0").expect("echo server");
    let (mut browser, mut renderer) = channel_pair();
    for i in 0..MAX_UNACKED {
        let socket = TcpStream::connect(addr).expect("connect");
        browser
            .send(&[i as u8], Some(&socket))
            .await
            .expect("send within the unacknowledged limit");
    }
    for i in 0..MAX_UNACKED {
        let received = renderer.recv().await.expect("recv").expect("frame");
        assert_eq!(received.payload, [i as u8]);
        let mut stream = adopt(received);
        assert!(read_some(&mut stream).await.starts_with("conn:"));
    }
}

#[tokio::test]
async fn clean_close_at_a_frame_boundary_is_none() {
    let (mut browser, mut renderer) = channel_pair();
    browser.send(b"last", None).await.unwrap();
    drop(browser);
    assert_eq!(renderer.recv().await.unwrap().unwrap().payload, b"last");
    assert!(renderer.recv().await.unwrap().is_none());
}

#[tokio::test]
async fn oversized_payload_is_refused_before_sending() {
    let (mut browser, _renderer) = channel_pair();
    let big = vec![0u8; MAX_PAYLOAD + 1];
    let err = browser.send(&big, None).await.unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
}

#[tokio::test]
async fn ipv6_loopback_socket_round_trips() {
    let Ok(addr) = echo_server("[::1]:0") else {
        eprintln!("skipping: this host has no IPv6 loopback");
        return;
    };
    let (mut browser, mut renderer) = channel_pair();
    let conn = TcpStream::connect(addr).unwrap();
    browser.send(b"v6", Some(&conn)).await.unwrap();
    drop(conn);
    let mut stream = adopt(renderer.recv().await.unwrap().unwrap());
    assert!(stream.peer_addr().unwrap().is_ipv6());
    assert_eq!(read_some(&mut stream).await, "conn:1\n");
}

/// TLS stays in the renderer: the browser hands over a raw TCP
/// connection and the renderer completes the handshake over it.
#[allow(deprecated)] // ring provider pin, as in spiral-net's tls.rs
#[tokio::test]
async fn tls_handshake_over_a_handed_over_socket() {
    let generated =
        rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).expect("rcgen cert");
    let cert = CertificateDer::from(generated.cert.der().to_vec());
    let key = PrivateKeyDer::try_from(generated.signing_key.serialize_der()).expect("key");
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let server_config = rustls::ServerConfig::builder_with_provider(Arc::clone(&provider))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert.clone()], key)
        .unwrap();
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(server_config));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let (tcp, _) = listener.accept().await.unwrap();
        let mut tls = acceptor.accept(tcp).await.unwrap();
        let mut buf = [0u8; 64];
        let n = tls.read(&mut buf).await.unwrap();
        tls.write_all(&[b"tls-echo:", &buf[..n]].concat())
            .await
            .unwrap();
        tls.flush().await.unwrap();
    });

    let (mut browser, mut renderer) = channel_pair();
    let conn = TcpStream::connect(addr).unwrap();
    browser.send(b"tls", Some(&conn)).await.unwrap();
    drop(conn);
    let tcp = adopt(renderer.recv().await.unwrap().unwrap());

    let mut roots = rustls::RootCertStore::empty();
    roots.add(cert).unwrap();
    let client_config = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    let connector = tokio_rustls::TlsConnector::from(Arc::new(client_config));
    let mut tls = connector
        .connect(ServerName::try_from("localhost").unwrap(), tcp)
        .await
        .expect("TLS handshake over the handed-over socket");
    tls.write_all(b"hello").await.unwrap();
    let mut buf = [0u8; 64];
    let n = tls.read(&mut buf).await.unwrap();
    assert_eq!(&buf[..n], b"tls-echo:hello");
}

/// The receiver accepts only TCP/IP stream sockets: a unix-domain
/// stream passed in a socket frame is refused.
#[cfg(unix)]
#[tokio::test]
async fn non_tcp_descriptor_is_refused() {
    use std::os::fd::OwnedFd;
    let (mut browser, mut renderer) = channel_pair();
    let (unix_a, _unix_b) = std::os::unix::net::UnixStream::pair().unwrap();
    let not_tcp = TcpStream::from(OwnedFd::from(unix_a));
    browser.send(b"bogus", Some(&not_tcp)).await.unwrap();
    let err = renderer.recv().await.unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData, "{err}");
}

/// A socket frame with no descriptor is a protocol error, not a
/// frame with `socket: None`.
#[cfg(unix)]
#[tokio::test]
async fn socket_frame_without_descriptor_is_refused() {
    let (a, b) = tokio::net::UnixStream::pair().unwrap();
    let mut renderer = HandoffChannel::new(b);
    // Hand-built header: 2-byte payload, socket flag set, no fd.
    a.writable().await.unwrap();
    a.try_write(&[2, 0, 0, 0, 1, b'h', b'i']).unwrap();
    let err = renderer.recv().await.unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData, "{err}");
}

#[tokio::test]
async fn sender_holds_a_duplicate_until_the_receiver_acknowledges() {
    let addr = echo_server("127.0.0.1:0").unwrap();
    let (mut browser, mut renderer) = channel_pair();
    let conn = TcpStream::connect(addr).unwrap();
    browser.send(b"sock", Some(&conn)).await.unwrap();
    drop(conn);
    assert_eq!(browser.unacknowledged(), 1);

    // Taking the socket sends the ack; the sender consumes it on
    // its next recv, which returns only the real frame after it.
    let received = renderer.recv().await.unwrap().unwrap();
    assert!(received.socket.is_some());
    renderer.send(b"reply", None).await.unwrap();
    assert_eq!(browser.recv().await.unwrap().unwrap().payload, b"reply");
    assert_eq!(browser.unacknowledged(), 0);
}

/// Regression (M3-34): a socket whose only reference is in flight
/// can be flushed by the kernel's unix-socket garbage collection
/// when other unix sockets carrying descriptors close concurrently
/// (measured on macOS: the receiver's socket read EOF at once in
/// about 1 run in 16 under load). Many concurrent handoffs whose
/// senders drop immediately, against a thread churning such
/// sockets, must all deliver live sockets.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn handoffs_survive_concurrent_unix_socket_churn() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let addr = echo_server("127.0.0.1:0").unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let churn_stop = Arc::clone(&stop);
    let churn = std::thread::spawn(move || {
        use std::os::fd::AsFd;
        while !churn_stop.load(Ordering::Relaxed) {
            let (a, b) = std::os::unix::net::UnixStream::pair().unwrap();
            let (x, _y) = std::os::unix::net::UnixStream::pair().unwrap();
            let fds = [x.as_fd()];
            let mut space =
                [std::mem::MaybeUninit::<u8>::uninit(); rustix::cmsg_space!(ScmRights(1))];
            let mut control = rustix::net::SendAncillaryBuffer::new(&mut space);
            control.push(rustix::net::SendAncillaryMessage::ScmRights(&fds));
            let _ = rustix::net::sendmsg(
                &a,
                &[std::io::IoSlice::new(b"x")],
                &mut control,
                rustix::net::SendFlags::empty(),
            );
            drop((a, b, x)); // closes with a descriptor in flight
        }
    });

    let mut tasks = Vec::new();
    for _ in 0..8 {
        tasks.push(tokio::spawn(async move {
            let mut failures = 0;
            for _ in 0..25 {
                let (mut browser, mut renderer) = channel_pair();
                let conn = TcpStream::connect(addr).unwrap();
                browser.send(b"s", Some(&conn)).await.unwrap();
                drop(conn);
                let mut stream = adopt(renderer.recv().await.unwrap().unwrap());
                if !read_some(&mut stream).await.starts_with("conn:") {
                    failures += 1;
                }
            }
            failures
        }));
    }
    let mut failures = 0;
    for task in tasks {
        failures += task.await.unwrap();
    }
    stop.store(true, Ordering::Relaxed);
    churn.join().unwrap();
    assert_eq!(
        failures, 0,
        "{failures} of 200 handed-over sockets arrived dead"
    );
}
