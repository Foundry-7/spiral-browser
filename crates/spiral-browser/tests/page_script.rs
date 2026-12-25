//! Integration test: classic page scripts run in the
//! renderer process and their DOM mutations are what the
//! shell presents (M3-24, wave I-4).
//!
//! Drives the shell's own navigate path headless against a
//! loopback routing server. The page's external script (in
//! `<head>`) runs first, then the inline script: element
//! lookup, text/attribute mutation, element creation and
//! insertion, a `DOMContentLoaded` listener, and a 0ms
//! timer. The presented frame must pixel-match rendering
//! the statically mutated page, and the server must have
//! seen the external script fetched through the renderer.
//! A second page under `Content-Security-Policy:
//! script-src 'none'` must present its original pixels:
//! the inline script never runs.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use spiral_browser::{fixture_by_name, ShellApp, WindowConfig};

/// Expected presented frame (M3-54): remote pages paint
/// the strip-subtracted viewport (1024x740 of the default
/// 1024x768 window), so expectations render at that size.
fn expected_frame(html: impl AsRef<str>) -> spiral_render::SoftwareRenderer {
    let dom = spiral_fmt::parse_html(html.as_ref()).expect("parse expected page");
    spiral_browser::slice::render_dom_frame_view(
        &dom,
        &spiral_fmt::Stylesheet::default(),
        &spiral_browser::slice::RenderImages::default(),
        &spiral_browser::slice::PageView {
            width: 1024.0,
            height: 740.0,
            scroll_y: 0.0,
            scale: 1.0,
            fragment: None,
        },
    )
    .expect("render expected page")
    .renderer
}

const INLINE_SCRIPT: &str = "const app = document.getElementById('app');\
    const h = document.createElement('h2');\
    h.textContent = 'Inserted';\
    h.setAttribute('data-seen', app.textContent);\
    document.body.appendChild(h);\
    app.textContent = 'Scripted';\
    document.addEventListener('DOMContentLoaded', () => { \
    document.getElementById('ext').textContent = 'DCL'; });\
    setTimeout(() => { document.getElementById('app').textContent = 'Timer'; }, 0);";

const EXTERNAL_JS: &str = "document.getElementById('ext').textContent = 'External';";

fn page_html(app_text: &str, ext_text: &str, inserted: bool) -> String {
    let heading = if inserted {
        "<h2 data-seen=\"Original\">Inserted</h2>"
    } else {
        ""
    };
    format!(
        "<html><head><title>Script Fixture</title>\
         <script src=\"/app.js\"></script></head>\
         <body><div id=\"app\">{app_text}</div>\
         <div id=\"ext\">{ext_text}</div>\
         <script>{INLINE_SCRIPT}</script>{heading}</body></html>"
    )
}

const CSP_HTML: &str = "<html><head><title>CSP Fixture</title></head>\
    <body><div id=\"app\">Original</div>\
    <script>document.getElementById('app').textContent = 'Blocked';</script>\
    </body></html>";

const CSP_BLOCKED_HTML: &str = "<html><head><title>CSP Fixture</title></head>\
    <body><div id=\"app\">Blocked</div>\
    <script>document.getElementById('app').textContent = 'Blocked';</script>\
    </body></html>";

const CROSS_ORIGIN_JS: &str = "document.getElementById('app').textContent = 'CrossOrigin';";

/// A page on origin A loading a cross-origin script on origin B.
fn cross_origin_page_html(script_url: &str, app_text: &str) -> String {
    format!(
        "<html><head><title>Cross Origin Fixture</title>\
         <script src=\"{script_url}\"></script></head>\
         <body><div id=\"app\">{app_text}</div></body></html>"
    )
}

const SLOW_JS: &str = "// deliberately slow external script\n";

fn slow_page_html(app_text: &str) -> String {
    format!(
        "<html><head><title>Slow Fixture</title>\
         <script src=\"/slow.js\"></script></head>\
         <body><div id=\"app\">{app_text}</div>\
         <script>setTimeout(() => {{ \
         document.getElementById('app').textContent = 'Ready'; }}, 0);</script>\
         </body></html>"
    )
}

fn throw_page_html(app_text: &str) -> String {
    format!(
        "<html><head><title>Throw Fixture</title></head>\
         <body><div id=\"app\">{app_text}</div>\
         <script>\
         setTimeout(() => {{ throw new Error('boom-one'); }}, 0);\
         setTimeout(() => {{ throw new Error('boom-two'); }}, 50);\
         setTimeout(() => {{ \
         document.getElementById('app').textContent = 'AfterThrow'; }}, 100);\
         </script></body></html>"
    )
}

fn redirect_page_html(app_text: &str) -> String {
    format!(
        "<html><head><title>Redirect Fixture</title>\
         <script src=\"/redir.js\"></script></head>\
         <body><div id=\"app\">{app_text}</div></body></html>"
    )
}

/// Loopback server routing by path and recording every
/// requested path (the external-script fetch is part of
/// the evidence).
struct RoutingServer {
    port: u16,
    paths: Arc<Mutex<Vec<String>>>,
}

impl RoutingServer {
    fn start() -> Self {
        Self::start_inner(None, None)
    }

    /// A server whose `/redir.js` answers a 302 to
    /// `redirect_target`, and whose `/redir-page` optionally
    /// sends a `Content-Security-Policy` header.
    fn start_with_redirect(redirect_target: String, csp: Option<String>) -> Self {
        Self::start_inner(Some(redirect_target), csp)
    }

    /// A server whose `/cross-page` embeds `<script src="{script_url}">`
    /// with an optional `Content-Security-Policy` header.
    fn start_with_cross_script(script_url: String, csp: Option<String>) -> Self {
        Self::start_inner(Some(script_url), csp)
    }

    fn start_inner(target_url: Option<String>, csp: Option<String>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind routing server");
        let port = listener.local_addr().expect("routing addr").port();
        let paths = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&paths);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                let mut buf = [0u8; 4096];
                let mut received: Vec<u8> = Vec::new();
                let mut header_done = false;
                while !header_done {
                    match stream.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            received.extend_from_slice(&buf[..n]);
                            header_done = received.windows(4).any(|w| w == b"\r\n\r\n");
                        }
                    }
                }
                let request = String::from_utf8_lossy(&received).into_owned();
                let path = request
                    .split_whitespace()
                    .nth(1)
                    .unwrap_or("/")
                    .split('?')
                    .next()
                    .unwrap_or("/")
                    .to_string();
                recorded.lock().expect("paths lock").push(path.clone());
                if path == "/slow.js" {
                    // Longer than the renderer's 1s timer
                    // budget: fetch time must not be charged
                    // against it (review round 2).
                    std::thread::sleep(Duration::from_millis(1200));
                }
                let (status, body, content_type, extra) = match path.as_str() {
                    "/app.js" => (
                        "200 OK",
                        EXTERNAL_JS.to_string(),
                        "text/javascript",
                        String::new(),
                    ),
                    "/slow.js" => (
                        "200 OK",
                        SLOW_JS.to_string(),
                        "text/javascript",
                        String::new(),
                    ),
                    "/slow-page" => (
                        "200 OK",
                        slow_page_html("Original"),
                        "text/html",
                        String::new(),
                    ),
                    "/throw-page" => (
                        "200 OK",
                        throw_page_html("Original"),
                        "text/html",
                        String::new(),
                    ),
                    "/x.js" => (
                        "200 OK",
                        CROSS_ORIGIN_JS.to_string(),
                        "text/javascript",
                        String::new(),
                    ),
                    "/mod-dep.js" => (
                        "200 OK",
                        "export const prefix = 'Mod'; export default function join(v) { return prefix + ':' + v; }".to_string(),
                        "text/javascript",
                        String::new(),
                    ),
                    "/mod-main.js" => (
                        "200 OK",
                        "import join from '/mod-dep.js'; const el = document.getElementById('app'); el.textContent = join(el.textContent);".to_string(),
                        "text/javascript",
                        String::new(),
                    ),
                    "/module-page" => (
                        "200 OK",
                        "<html><head><title>Module Fixture</title>\
                         <script type=\"module\" src=\"/mod-main.js\"></script></head>\
                         <body><div id=\"app\">Original</div>\
                         <script>document.getElementById('app').textContent = 'Sync';</script>\
                         </body></html>".to_string(),
                        "text/html",
                        String::new(),
                    ),
                    "/defer-dyn-js.js" => (
                        "200 OK",
                        "document.getElementById('order').textContent += ':Defer';".to_string(),
                        "text/javascript",
                        String::new(),
                    ),
                    "/depth-page" => (
                        "200 OK",
                        "<html><head><title>Depth Fixture</title>\
                         <script defer src=\"/defer-dyn-js.js\"></script></head>\
                         <body onload=\"document.getElementById('order').textContent += ':BodyOnload';\">\
                         <div id=\"order\">Start</div>\
                         <div id=\"box\"></div>\
                         <script>\
                         const s = document.createElement('script');\
                         s.textContent = \"document.getElementById('order').textContent += ':Dyn';\";\
                         document.body.appendChild(s);\
                         document.querySelector('#box').innerHTML = '<b>OK</b>';\
                         </script></body></html>".to_string(),
                        "text/html",
                        String::new(),
                    ),
                    "/runaway-page" => (
                        "200 OK",
                        "<html><head><title>Runaway Fixture</title></head>\
                         <body><div id=\"app\">Original</div>\
                         <script>try { while (true) {} } finally { while (true) {} }</script>\
                         <script>document.getElementById('app').textContent = 'Recovered';</script>\
                         </body></html>".to_string(),
                        "text/html",
                        String::new(),
                    ),
                    "/runaway-timer-page" => (
                        "200 OK",
                        "<html><head><title>Runaway Timer Fixture</title></head>\
                         <body><div id=\"app\">Original</div>\
                         <script>setTimeout(function() { while (true) {} }, 10);</script>\
                         <script>document.getElementById('app').textContent = 'Presented';</script>\
                         </body></html>".to_string(),
                        "text/html",
                        String::new(),
                    ),
                    "/innerhtml-script-page" => (
                        "200 OK",
                        "<html><head><title>InnerHTML Script Fixture</title></head>\
                         <body><div id=\"app\">Safe</div><div id=\"box\"></div>\
                         <script>\
                         document.getElementById('box').innerHTML = \
                           '<script>document.getElementById(\"app\").textContent = \"PWNED\";</scr' + 'ipt><b>OK</b>';\
                         </script></body></html>".to_string(),
                        "text/html",
                        String::new(),
                    ),
                    "/redir.js" => match &target_url {
                        Some(target) => (
                            "302 Found",
                            String::new(),
                            "text/plain",
                            format!("location: {target}\r\n"),
                        ),
                        None => ("404 Not Found", String::new(), "text/plain", String::new()),
                    },
                    "/redir-page" => {
                        let extra = csp
                            .as_deref()
                            .map(|c| format!("content-security-policy: {c}\r\n"))
                            .unwrap_or_default();
                        (
                            "200 OK",
                            redirect_page_html("Original"),
                            "text/html",
                            extra,
                        )
                    }
                    "/cross-page" => {
                        let extra = csp
                            .as_deref()
                            .map(|c| format!("content-security-policy: {c}\r\n"))
                            .unwrap_or_default();
                        let body = target_url
                            .as_deref()
                            .map(|u| cross_origin_page_html(u, "Original"))
                            .unwrap_or_default();
                        ("200 OK", body, "text/html", extra)
                    }
                    "/csp" => (
                        "200 OK",
                        CSP_HTML.to_string(),
                        "text/html",
                        "content-security-policy: script-src 'none'\r\n".to_string(),
                    ),
                    "/page" => (
                        "200 OK",
                        page_html("Original", "ExternalOriginal", false),
                        "text/html",
                        String::new(),
                    ),
                    _ => ("404 Not Found", String::new(), "text/plain", String::new()),
                };
                let response = format!(
                    "HTTP/1.1 {status}\r\ncontent-type: {content_type}\r\ncontent-length: {}\r\nconnection: close\r\n{extra}\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes());
            }
        });
        Self { port, paths }
    }

    fn url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}{path}", self.port)
    }

    fn saw(&self, path: &str) -> bool {
        self.paths
            .lock()
            .expect("paths lock")
            .iter()
            .any(|seen| seen == path)
    }
}

fn shell() -> ShellApp {
    let alpha = fixture_by_name("alpha").expect("alpha fixture");
    ShellApp::new(
        WindowConfig {
            ephemeral: true,
            ..WindowConfig::default()
        },
        alpha,
    )
    .expect("shell app")
}

/// Poll until the remote frame is presented (or the deadline
/// passes, which fails the test with the shell's state).
fn drive_until_presented(app: &mut ShellApp) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !app.poll_renderer() {
        assert!(
            app.navigation_error().is_none(),
            "navigation failed: {:?}",
            app.navigation_error()
        );
        assert!(
            Instant::now() < deadline,
            "timed out waiting for renderer frame (pending: {:?})",
            app.current_url()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn page_scripts_run_in_renderer_and_mutate_the_presented_frame() {
    let server = RoutingServer::start();
    let mut app = shell();
    app.navigate_to(&server.url("/page")).expect("navigate");

    drive_until_presented(&mut app);

    assert!(
        server.saw("/app.js"),
        "external script must be fetched through the renderer client; saw: {:?}",
        server.paths.lock().expect("paths lock")
    );
    let expected_html = page_html("Timer", "DCL", true);
    let expected = expected_frame(expected_html);
    assert_eq!(
        app.frame().pixels(),
        expected.pixels(),
        "presented frame must show the script-mutated page (timer text, insert, DCL)"
    );
    let original = expected_frame(page_html("Original", "ExternalOriginal", false));
    assert_ne!(
        app.frame().pixels(),
        original.pixels(),
        "presented frame must differ from the unscripted page"
    );
}

#[test]
fn csp_script_src_none_blocks_inline_page_script() {
    let server = RoutingServer::start();
    let mut app = shell();
    app.navigate_to(&server.url("/csp")).expect("navigate");

    drive_until_presented(&mut app);

    let expected = expected_frame(CSP_HTML);
    assert_eq!(
        app.frame().pixels(),
        expected.pixels(),
        "CSP script-src 'none' must leave the original page presented"
    );
    let blocked = expected_frame(CSP_BLOCKED_HTML);
    assert_ne!(
        app.frame().pixels(),
        blocked.pixels(),
        "control: had the script run, the frame would show its text"
    );
}

/// M3-45: A cross-origin external script allowed by the
/// document CSP executes and mutates the presented frame.
#[test]
fn cross_origin_script_allowed_by_csp_executes() {
    let origin_b = RoutingServer::start();
    let script_url = origin_b.url("/x.js");
    let origin_b_origin = format!("http://127.0.0.1:{}", origin_b.port);
    let server_a = RoutingServer::start_with_cross_script(
        script_url.clone(),
        Some(format!("script-src 'self' {origin_b_origin}")),
    );
    let mut app = shell();
    app.navigate_to(&server_a.url("/cross-page"))
        .expect("navigate");

    drive_until_presented(&mut app);

    assert!(
        origin_b.saw("/x.js"),
        "cross-origin script must be fetched; B saw: {:?}",
        origin_b.paths.lock().expect("paths lock")
    );
    let expected = expected_frame(cross_origin_page_html(&script_url, "CrossOrigin"));
    assert_eq!(
        app.frame().pixels(),
        expected.pixels(),
        "CSP-allowed cross-origin script must execute"
    );
}

/// M3-45: A same-origin `src` that redirects cross-origin
/// is blocked when `Content-Security-Policy: script-src 'self'`
/// is set (per-hop SecurityContext enforcement).
#[test]
fn cross_origin_redirect_of_external_script_is_blocked_by_csp_self() {
    let origin_b = RoutingServer::start();
    let server_a = RoutingServer::start_with_redirect(
        origin_b.url("/x.js"),
        Some("script-src 'self'".to_string()),
    );
    let mut app = shell();
    app.navigate_to(&server_a.url("/redir-page"))
        .expect("navigate");

    drive_until_presented(&mut app);

    assert!(
        !origin_b.saw("/x.js"),
        "CSP script-src 'self' must block the cross-origin redirect hop before dialling B; B saw: {:?}",
        origin_b.paths.lock().expect("paths lock")
    );
    let expected = expected_frame(redirect_page_html("Original"));
    assert_eq!(
        app.frame().pixels(),
        expected.pixels(),
        "cross-origin redirect blocked by CSP must not execute"
    );
}

/// Review round 2 regression: a slow external-script
/// fetch must not consume the timer budget — a 0ms timer
/// scheduled after the fetch still fires.
#[test]
fn slow_external_script_does_not_starve_later_timers() {
    let server = RoutingServer::start();
    let mut app = shell();
    app.navigate_to(&server.url("/slow-page"))
        .expect("navigate");

    drive_until_presented(&mut app);

    let expected = expected_frame(slow_page_html("Ready"));
    assert_eq!(
        app.frame().pixels(),
        expected.pixels(),
        "0ms timer after a slow fetch must still fire"
    );
}

/// Review round 2 regression: throwing timer callbacks
/// are logged and pumping continues to later timers in
/// the same stage.
#[test]
fn throwing_timers_do_not_stop_later_timers() {
    let server = RoutingServer::start();
    let mut app = shell();
    app.navigate_to(&server.url("/throw-page"))
        .expect("navigate");

    drive_until_presented(&mut app);

    let expected = expected_frame(throw_page_html("AfterThrow"));
    assert_eq!(
        app.frame().pixels(),
        expected.pixels(),
        "timer after two throwing timers must still fire"
    );
    let original = expected_frame(throw_page_html("Original"));
    assert_ne!(
        app.frame().pixels(),
        original.pixels(),
        "control: the writing timer must have run"
    );
}

/// M3-45: `type="module"` fetches its static import graph
/// through the renderer client and runs deferred (after
/// synchronous classic scripts).
#[test]
fn module_script_fetches_imports_and_runs_deferred() {
    let server = RoutingServer::start();
    let mut app = shell();
    app.navigate_to(&server.url("/module-page"))
        .expect("navigate");

    drive_until_presented(&mut app);

    assert!(server.saw("/mod-main.js"));
    assert!(server.saw("/mod-dep.js"));
    let expected = expected_frame(
        "<html><head><title>Module Fixture</title></head>\
         <body><div id=\"app\">Mod:Sync</div></body></html>",
    );
    assert_eq!(
        app.frame().pixels(),
        expected.pixels(),
        "module must run after sync script and combine imported default with Sync"
    );
}

/// M3-45: `defer` scripts, dynamically inserted scripts,
/// `querySelector` + `innerHTML`, and `<body onload>` run in order.
#[test]
fn defer_dynamic_script_dom_depth_and_body_onload() {
    let server = RoutingServer::start();
    let mut app = shell();
    app.navigate_to(&server.url("/depth-page"))
        .expect("navigate");

    drive_until_presented(&mut app);

    let expected = expected_frame(
        "<html><head><title>Depth Fixture</title></head>\
         <body><div id=\"order\">Start:Dyn:Defer:BodyOnload</div>\
         <div id=\"box\"><b>OK</b></div></body></html>",
    );
    assert_eq!(
        app.frame().pixels(),
        expected.pixels(),
        "dynamic, defer, querySelector/innerHTML, and body onload must all land"
    );
}

/// M3-45: A tight infinite loop hits the execution budget
/// without hanging the renderer, and later scripts still run.
#[test]
fn runaway_script_hits_budget_and_later_script_runs() {
    let server = RoutingServer::start();
    let mut app = shell();
    app.navigate_to(&server.url("/runaway-page"))
        .expect("navigate");

    drive_until_presented(&mut app);

    let expected = expected_frame(
        "<html><head><title>Runaway Fixture</title></head>\
         <body><div id=\"app\">Recovered</div></body></html>",
    );
    assert_eq!(
        app.frame().pixels(),
        expected.pixels(),
        "script after runaway loop must still execute"
    );
}

/// Review fix regression: a delayed infinite-loop timer
/// firing in `pump_page_timers` hits the execution
/// deadline without hanging the renderer, and the frame
/// still presents.
#[test]
fn delayed_runaway_timer_hits_budget_and_presents() {
    let server = RoutingServer::start();
    let mut app = shell();
    app.navigate_to(&server.url("/runaway-timer-page"))
        .expect("navigate");

    drive_until_presented(&mut app);

    let expected = expected_frame(
        "<html><head><title>Runaway Timer Fixture</title></head>\
         <body><div id=\"app\">Presented</div></body></html>",
    );
    assert_eq!(
        app.frame().pixels(),
        expected.pixels(),
        "delayed infinite-loop timer must abort and navigation must still present"
    );
}

/// Review fix regression: `<script>` elements parsed via
/// `innerHTML` are inert — sibling markup lands, but the
/// script's side effect does not run.
#[test]
fn innerhtml_script_is_inert_while_markup_lands() {
    let server = RoutingServer::start();
    let mut app = shell();
    app.navigate_to(&server.url("/innerhtml-script-page"))
        .expect("navigate");

    drive_until_presented(&mut app);

    let expected = expected_frame(
        "<html><head><title>InnerHTML Script Fixture</title></head>\
         <body><div id=\"app\">Safe</div><div id=\"box\"><b>OK</b></div></body></html>",
    );
    assert_eq!(
        app.frame().pixels(),
        expected.pixels(),
        "innerHTML markup must land while fragment-parsed script stays inert"
    );
}
