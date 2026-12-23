//! A form on one site must not carry another site's
//! `SameSite=Strict` cookies (M3-49).
//!
//! Drives [`AgentPageSession`] through real renderer processes: the
//! page's own GET form, followed as a navigation, against loopback
//! servers on `localhost` and `127.0.0.1` (different sites). What
//! each request carried is read from the server's side.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use spiral_browser::mcp::{located_renderer_program, AgentPageSession, AgentRendererConfig};
use spiral_browser::RendererHost;
use spiral_core::{BrowserToRenderer, IPCMessage, RendererToBrowser, TabId};
use spiral_net::EgressPolicy;

/// Loopback server recording each request's target and `Cookie`.
/// `/set` stores one Strict and one Lax cookie, `/form` holds a GET
/// form to `form_action`, `/bad` fails.
struct Server {
    port: u16,
    requests: Arc<Mutex<Vec<(String, String)>>>,
}

impl Server {
    fn start(form_action: &str) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&requests);
        let action = form_action.to_string();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                let mut received: Vec<u8> = Vec::new();
                let mut buf = [0u8; 4096];
                while !received.windows(4).any(|w| w == b"\r\n\r\n") {
                    match stream.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => received.extend_from_slice(&buf[..n]),
                    }
                }
                let request = String::from_utf8_lossy(&received).into_owned();
                let target = request.split_whitespace().nth(1).unwrap_or("/").to_string();
                let cookie = request
                    .lines()
                    .filter_map(|line| line.split_once(':'))
                    .find(|(name, _)| name.eq_ignore_ascii_case("cookie"))
                    .map(|(_, value)| value.trim().to_string())
                    .unwrap_or_default();
                recorded
                    .lock()
                    .expect("lock")
                    .push((target.clone(), cookie));
                let (status, extra) = match target.split('?').next().unwrap_or("") {
                    "/set" => (
                        "200 OK",
                        "set-cookie: strict=1; Path=/; SameSite=Strict\r\n\
                         set-cookie: lax=1; Path=/; SameSite=Lax\r\n"
                            .to_string(),
                    ),
                    "/bad" => ("500 Internal Server Error", String::new()),
                    _ => ("200 OK", String::new()),
                };
                let mut body = format!(
                    "<html><body><form id=\"out\" action=\"{action}\"><input name=\"q\" value=\"x\"></form>\
                     <form id=\"own\" action=\"/echo\"></form></body></html>"
                );
                if status != "200 OK" {
                    // An error with a page to show would not fail.
                    body.clear();
                }
                let _ = stream.write_all(
                    format!(
                        "HTTP/1.1 {status}\r\ncontent-type: text/html\r\ncontent-length: {}\r\nconnection: close\r\n{extra}\r\n{body}",
                        body.len()
                    )
                    .as_bytes(),
                );
            }
        });
        Self { port, requests }
    }

    /// The `Cookie` header of the latest request for `path`.
    fn cookies_for(&self, path: &str) -> String {
        self.requests
            .lock()
            .expect("lock")
            .iter()
            .rev()
            .find(|(target, _)| target.split('?').next() == Some(path))
            .map(|(_, cookie)| cookie.clone())
            .unwrap_or_else(|| panic!("no request for {path}"))
    }
}

fn session(ports: &[u16]) -> AgentPageSession {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    AgentPageSession::with_config(AgentRendererConfig {
        program: located_renderer_program(),
        runtime_dir: std::env::temp_dir().join(format!("sfc-{}-{seq}", std::process::id())),
        profile_dir: None,
        cookie_store: None,
        broker_egress: Some(
            EgressPolicy::confined()
                .with_allowed_hosts(["127.0.0.1", "localhost"])
                .with_allowed_ports(ports.iter().copied())
                .with_loopback_allowed(true),
        ),
    })
    .expect("agent session")
}

/// `shop` holds the cookies; `other` is the site with the form.
/// Returns with the session on `other`'s form page.
async fn on_the_other_site() -> (Server, String, AgentPageSession) {
    let shop = Server::start("/unused");
    let shop_url = format!("http://127.0.0.1:{}", shop.port);
    let other = Server::start(&format!("{shop_url}/echo"));
    let other_url = format!("http://localhost:{}", other.port);
    let mut session = session(&[shop.port, other.port]);
    session.navigate(&format!("{shop_url}/set")).await.unwrap();
    session
        .navigate(&format!("{other_url}/form"))
        .await
        .unwrap();
    (shop, shop_url, session)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cross_site_form_get_withholds_strict_cookies() {
    let (shop, shop_url, mut session) = on_the_other_site().await;
    session.submit_form("#out").await.unwrap();
    // Lax cookies belong on a top-level GET; Strict ones do not.
    assert_eq!(shop.cookies_for("/echo"), "lax=1");

    // A failed navigation loads that page again, with the same
    // cookies as the first time.
    session
        .navigate(&format!("{shop_url}/bad"))
        .await
        .expect_err("500");
    assert_eq!(shop.cookies_for("/bad"), "strict=1; lax=1");
    let echoes = shop.requests.lock().expect("lock");
    let echoes: Vec<&str> = echoes
        .iter()
        .filter(|(target, _)| target.starts_with("/echo"))
        .map(|(_, cookie)| cookie.as_str())
        .collect();
    assert_eq!(echoes, ["lax=1", "lax=1"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn same_site_forms_and_direct_navigations_keep_strict_cookies() {
    let (shop, shop_url, mut session) = on_the_other_site().await;
    // A typed address has no submitting site.
    session.navigate(&format!("{shop_url}/form")).await.unwrap();
    assert_eq!(shop.cookies_for("/form"), "strict=1; lax=1");
    session.submit_form("#own").await.unwrap();
    assert_eq!(shop.cookies_for("/echo"), "strict=1; lax=1");
}

/// Wait for the navigation to finish; true when a page was drawn (a
/// failed one is answered with a bare completion).
async fn finished(host: &mut RendererHost, site: &str) -> bool {
    let mut drawn = false;
    loop {
        let message = tokio::time::timeout(Duration::from_secs(15), host.next_message(site))
            .await
            .expect("renderer answers in time")
            .expect("renderer channel open");
        match message {
            IPCMessage::RendererToBrowser(RendererToBrowser::Frame { .. }) => drawn = true,
            IPCMessage::RendererToBrowser(RendererToBrowser::NavigateComplete { .. }) => {
                return drawn
            }
            _ => {}
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reload_or_a_bad_initiator_never_adds_strict_cookies() {
    const TAB: TabId = TabId(1);
    const VIEW: (f32, f32) = (1024.0, 768.0);
    let shop = Server::start("/unused");
    let site = format!("http://127.0.0.1:{}", shop.port);
    let runtime = std::env::temp_dir().join(format!("sfr-{}", std::process::id()));
    let mut host = RendererHost::new(located_renderer_program(), &runtime, Vec::new(), None)
        .expect("renderer host");
    host.ensure_renderer(TAB, &format!("{site}/set"), VIEW)
        .await
        .unwrap();
    assert!(finished(&mut host, &site).await);

    // Reached from another site's form, then reloaded.
    host.ensure_renderer_from(
        TAB,
        &format!("{site}/echo"),
        VIEW,
        Some("http://localhost/form"),
    )
    .await
    .unwrap();
    assert!(finished(&mut host, &site).await);
    host.queue_message(
        TAB,
        IPCMessage::BrowserToRenderer(BrowserToRenderer::Reload { tab_id: TAB }),
    )
    .unwrap();
    host.flush(TAB).await.unwrap();
    assert!(finished(&mut host, &site).await);

    // An initiator that is not a URL: no page, and no request at all.
    host.ensure_renderer_from(TAB, &format!("{site}/bad-from"), VIEW, Some("not a url"))
        .await
        .unwrap();
    assert!(!finished(&mut host, &site).await);

    // A shared-trusted URL has no renderer to judge the initiator, so
    // a page may not open one; a typed address still may.
    assert!(host.ensure_renderer(TAB, "about:blank", VIEW).await.is_ok());
    assert!(host
        .ensure_renderer_from(TAB, "about:blank", VIEW, Some("http://localhost/form"))
        .await
        .is_err());
    host.shutdown().await;
    let _ = std::fs::remove_dir_all(&runtime);

    let seen = shop.requests.lock().expect("lock").clone();
    let expected = [("/set", ""), ("/echo", "lax=1"), ("/echo", "lax=1")];
    assert_eq!(
        seen,
        expected.map(|(path, cookie)| (path.to_string(), cookie.to_string()))
    );
}
