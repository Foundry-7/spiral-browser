//! Shared loopback test server for the M2-10 integration suites.
//!
//! A `std` thread server speaking HTTP/1.1 keep-alive: it records
//! every request, asks the handler closure for the raw response,
//! and loops for the next request on the same connection — which
//! is what makes redirect chains and connection-pool reuse
//! observable. No external network is touched.
//!
//! Each integration binary includes this module but uses only the
//! subset it needs, so unused-harness items are expected here.
#![allow(dead_code)]

use std::io::{BufReader, Read, Write};
use std::net::{IpAddr, TcpListener};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// One recorded HTTP request.
#[derive(Debug, Clone)]
pub struct RecordedRequest {
    pub method: String,
    pub path: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl RecordedRequest {
    /// Case-insensitive header lookup (last value wins).
    #[must_use]
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .rev()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

/// A running loopback server and its observations.
pub struct TestServer {
    pub port: u16,
    requests: Arc<Mutex<Vec<RecordedRequest>>>,
    accepts: Arc<AtomicUsize>,
}

impl TestServer {
    /// Every request received so far, in arrival order.
    #[must_use]
    pub fn requests(&self) -> Vec<RecordedRequest> {
        self.requests.lock().expect("requests lock").clone()
    }

    /// Paths of every request received, in order.
    #[must_use]
    pub fn paths(&self) -> Vec<String> {
        self.requests
            .lock()
            .expect("requests lock")
            .iter()
            .map(|r| r.path.clone())
            .collect()
    }

    /// How many TCP connections were accepted (pooling evidence).
    #[must_use]
    pub fn accept_count(&self) -> usize {
        self.accepts.load(Ordering::SeqCst)
    }

    /// Base URL for this server.
    #[must_use]
    pub fn base(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }
}

/// Start a server whose responses come from `handler`, which maps
/// each recorded request to a raw HTTP response (status line +
/// headers + blank line + body).
pub fn start<F>(handler: F) -> TestServer
where
    F: Fn(&RecordedRequest) -> String + Send + Sync + 'static,
{
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind loopback server");
    let port = listener.local_addr().expect("local addr").port();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let accepts = Arc::new(AtomicUsize::new(0));
    let handler = Arc::new(handler);
    let accept_counter = Arc::clone(&accepts);
    let recorded = Arc::clone(&requests);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { continue };
            accept_counter.fetch_add(1, Ordering::SeqCst);
            let handler = Arc::clone(&handler);
            let recorded = Arc::clone(&recorded);
            std::thread::spawn(move || {
                let _ = stream.set_read_timeout(Some(Duration::from_secs(15)));
                let mut reader = BufReader::new(match stream.try_clone() {
                    Ok(clone) => clone,
                    Err(_) => return,
                });
                let mut writer = stream;
                while let Some(request) = read_request(&mut reader) {
                    recorded
                        .lock()
                        .expect("requests lock")
                        .push(request.clone());
                    let response = handler(&request);
                    if writer.write_all(response.as_bytes()).is_err() {
                        break;
                    }
                    let _ = writer.flush();
                    if request
                        .header("connection")
                        .is_some_and(|v| v.eq_ignore_ascii_case("close"))
                    {
                        break;
                    }
                }
            });
        }
    });
    TestServer {
        port,
        requests,
        accepts,
    }
}

fn read_request(reader: &mut BufReader<std::net::TcpStream>) -> Option<RecordedRequest> {
    let mut header_block = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        if find_subslice(&header_block, b"\r\n\r\n").is_some() {
            break;
        }
        match reader.read(&mut buf) {
            Ok(0) | Err(_) => return None,
            Ok(n) => header_block.extend_from_slice(&buf[..n]),
        }
        if header_block.len() > 1024 * 1024 {
            return None;
        }
    }
    let header_end = find_subslice(&header_block, b"\r\n\r\n").expect("terminator checked") + 4;
    let head = String::from_utf8_lossy(&header_block[..header_end]).into_owned();
    let mut lines = head.lines();
    let request_line = lines.next()?;
    let mut parts = request_line.split_whitespace();
    let method = parts.next()?.to_string();
    let path = parts.next()?.to_string();
    let mut headers = Vec::new();
    let mut content_length = 0usize;
    for line in lines {
        if line.is_empty() {
            continue;
        }
        if let Some((name, value)) = line.split_once(':') {
            let value = value.trim().to_string();
            if name.trim().eq_ignore_ascii_case("content-length") {
                content_length = value.parse().unwrap_or(0);
            }
            headers.push((name.trim().to_string(), value));
        }
    }
    let mut body = header_block[header_end..].to_vec();
    while body.len() < content_length {
        let mut chunk = [0u8; 4096];
        match reader.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => body.extend_from_slice(&chunk[..n]),
        }
    }
    body.truncate(content_length);
    // Any extra bytes already pulled into `header_block` beyond
    // this request are dropped: the client never pipelines, so
    // at most a pipelined byte here is test-harness traffic.
    Some(RecordedRequest {
        method,
        path,
        headers,
        body,
    })
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

/// A resolver returning 127.0.0.1 for every host.
pub struct FixedResolver(pub IpAddr);

impl spiral_net::Resolver for FixedResolver {
    fn resolve(
        &self,
        _domain: &str,
    ) -> impl std::future::Future<Output = spiral_core::Result<Vec<IpAddr>>> + Send {
        let ip = self.0;
        async move { Ok(vec![ip]) }
    }
}

/// A client whose DNS is pinned to loopback.
#[must_use]
pub fn loopback_client() -> spiral_network::Client<FixedResolver> {
    spiral_network::Client::new(FixedResolver(IpAddr::from([127, 0, 0, 1])))
}

/// Build a keep-alive 200 response with a text body.
#[must_use]
pub fn ok(body: &str) -> String {
    format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
}

/// Build a 302 response to `location`.
#[must_use]
pub fn redirect(location: &str) -> String {
    format!("HTTP/1.1 302 Found\r\nLocation: {location}\r\nContent-Length: 0\r\n\r\n")
}
