//! Integration test: typing into forms and submitting
//! them in the window (M3-55).
//!
//! Drives the shell through real renderer processes
//! against a loopback server. Form bands are block-sized
//! so viewport-logical click coordinates are exact.
//! The server records the last GET path and POST body so
//! submissions are proven at the wire, not just on screen.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use spiral_browser::{fixture_by_name, ShellApp, WindowConfig};
use spiral_core::FieldKey;

type Pixel = [u8; 4];

#[derive(Default)]
struct Hits {
    /// `"GET /path?query"` lines.
    gets: Mutex<Vec<String>>,
    /// Last POST body.
    last_post_body: Mutex<String>,
    /// `(path, Cookie header)` per request.
    cookies: Mutex<Vec<(String, String)>>,
}

fn recorded_cookie(hits: &Hits, path_contains: &str) -> Option<String> {
    hits.cookies
        .lock()
        .expect("hits lock")
        .iter()
        .rev()
        .find(|(path, _)| path.contains(path_contains))
        .map(|(_, cookie)| cookie.clone())
}

fn html_page(body: &str) -> Vec<u8> {
    format!("<html><head><title>t</title></head><body>{body}</body></html>").into_bytes()
}

/// One 60px band per control so click points are stable:
/// band tops sit at ~8 + 60*i (body margin), mids at +30.
fn band(inner: &str) -> String {
    format!("<div style=\"height:60px\">{inner}</div>")
}

fn search_form() -> Vec<u8> {
    html_page(&format!(
        "<form style=\"display:block\" action=\"/echo-get\" method=\"get\">\
         {}\
         {}\
         </form>{}",
        band("<input name=\"q\" style=\"display:block;width:200px;height:40px\">"),
        band("<input type=\"submit\" name=\"go\" value=\"Search\">"),
        band("tail"),
    ))
}

fn post_form() -> Vec<u8> {
    html_page(&format!(
        "<form style=\"display:block\" action=\"/echo-post\" method=\"post\">\
         {}\
         {}\
         {}\
         {}\
         {}\
         {}\
         {}\
         </form>{}",
        // band 0: user text input
        band("<input name=\"user\" style=\"display:block;width:200px;height:40px\">"),
        // band 1: password input
        band("<input type=\"password\" name=\"pw\" style=\"display:block;width:200px;height:40px\">"),
        // band 2: checkbox (unchecked) + label text
        band("<input type=\"checkbox\" name=\"agree\" value=\"yes\"> agree"),
        // band 3: radios a (unchecked) / b (checked)
        band(
            "<input type=\"radio\" name=\"choice\" value=\"a\"> A \
             <input type=\"radio\" name=\"choice\" value=\"b\" checked> B"
        ),
        // band 4: select (g selected)
        band(
            "<select name=\"color\" style=\"display:block;width:200px;height:40px\">\
             <option value=\"r\">Red</option><option value=\"g\" selected>Green</option></select>"
        ),
        // band 5: textarea
        band("<textarea name=\"note\" style=\"display:block;width:200px;height:40px\">hello</textarea>"),
        // band 6: submit button
        band("<input type=\"submit\" name=\"go\" value=\"Send\">"),
        band("tail"),
    ))
}

fn respond(
    path_with_query: &str,
    method: &str,
    body: &str,
    hits: &Hits,
    port: u16,
    dead_port: u16,
) -> (String, String, Vec<u8>) {
    let html = "content-type: text/html\r\n".to_string();
    let path = path_with_query.split('?').next().unwrap_or(path_with_query);
    match (method, path) {
        ("GET", "/search-form") => ("200 OK".into(), html, search_form()),
        ("GET", "/post-form") => (
            "200 OK".into(),
            format!("{html}set-cookie: strict=1; Path=/; SameSite=Strict\r\n"),
            post_form(),
        ),
        ("GET", "/xsite-form") => (
            "200 OK".into(),
            html,
            html_page(&format!(
                "<form style=\"display:block\" action=\"http://localhost:{port}/echo-post\" method=\"post\">\
                 {}\
                 {}\
                 </form>",
                band("<input name=\"user\" style=\"display:block;width:200px;height:40px\">"),
                band("<input type=\"submit\" name=\"go\" value=\"SendX\">"),
            )),
        ),
        ("GET", "/csp-form") => (
            "200 OK".into(),
            format!("{html}content-security-policy: form-action 'none'\r\n"),
            html_page(&format!(
                "<form style=\"display:block\" action=\"/echo-get\" method=\"get\">\
                 {}\
                 {}\
                 </form>",
                band("<input name=\"q\" style=\"display:block;width:200px;height:40px\">"),
                band("<input type=\"submit\" name=\"go\" value=\"Go\">"),
            )),
        ),
        ("GET", "/post-fail-form") => (
            "200 OK".into(),
            html,
            html_page(&format!(
                "<form style=\"display:block\" action=\"http://127.0.0.1:{dead_port}/echo-post\" method=\"post\">\
                 {}\
                 {}\
                 </form>",
                band("<input name=\"user\" style=\"display:block;width:200px;height:40px\">"),
                band("<input type=\"submit\" name=\"go\" value=\"Send\">"),
            )),
        ),
        ("GET", "/echo-get") => {
            hits.gets
                .lock()
                .expect("hits lock")
                .push(path_with_query.to_string());
            ("200 OK".into(), html, html_page("<p>echo-get-ok</p>"))
        }
        ("POST", "/echo-post") => {
            *hits.last_post_body.lock().expect("hits lock") = body.to_string();
            (
                "200 OK".into(),
                format!("{html}set-cookie: loc=1; Path=/; SameSite=Strict\r\n"),
                html_page(
                    "<a href=\"/echo-after\" style=\"display:block;height:60px;\
                     background-color:#00aa00\">next</a>",
                ),
            )
        }
        ("GET", "/echo-after") => ("200 OK".into(), html, html_page("<p>after-ok</p>")),
        ("GET", "/post-redir-form") => (
            "200 OK".into(),
            html,
            html_page(&format!(
                "<form style=\"display:block\" action=\"/echo-post-redir\" method=\"post\">\
                 {}\
                 {}\
                 </form>",
                band("<input name=\"user\" style=\"display:block;width:200px;height:40px\">"),
                band("<input type=\"submit\" name=\"go\" value=\"GoR\">"),
            )),
        ),
        ("POST", "/echo-post-redir") => (
            "307 Temporary Redirect".into(),
            format!("{html}location: http://localhost:{port}/echo-after\r\n"),
            Vec::new(),
        ),
        ("POST", "/echo-after") => {
            *hits.last_post_body.lock().expect("hits lock") = body.to_string();
            (
                "200 OK".into(),
                format!("{html}set-cookie: loc=1; Path=/; SameSite=Strict\r\n"),
                html_page(
                    "<a href=\"/echo-final\" style=\"display:block;height:60px;\
                     background-color:#00aa00\">final</a>",
                ),
            )
        }
        ("GET", "/echo-final") => ("200 OK".into(), html, html_page("<p>final-ok</p>")),
        ("GET", "/bounce-form") => (
            "200 OK".into(),
            html,
            html_page(&format!(
                "<form style=\"display:block\" action=\"http://localhost:{port}/bounce-target\" method=\"post\">\
                 {}\
                 {}\
                 </form>",
                band("<input name=\"user\" style=\"display:block;width:200px;height:40px\">"),
                band("<input type=\"submit\" name=\"go\" value=\"Bounce\">"),
            )),
        ),
        ("POST", "/bounce-target") => (
            "303 See Other".into(),
            format!("{html}location: http://127.0.0.1:{port}/echo-after303\r\n"),
            Vec::new(),
        ),
        ("GET", "/echo-after303") => ("200 OK".into(), html, html_page("<p>bounced-ok</p>")),
        ("GET", "/bounce307-form") => (
            "200 OK".into(),
            html,
            html_page(&format!(
                "<form style=\"display:block\" action=\"http://localhost:{port}/bounce-target307\" method=\"post\">\
                 {}\
                 {}\
                 </form>",
                band("<input name=\"user\" style=\"display:block;width:200px;height:40px\">"),
                band("<input type=\"submit\" name=\"go\" value=\"Bounce307\">"),
            )),
        ),
        ("POST", "/bounce-target307") => (
            "307 Temporary Redirect".into(),
            format!("{html}location: http://127.0.0.1:{port}/echo-post-final\r\n"),
            Vec::new(),
        ),
        ("POST", "/echo-post-final") => {
            *hits.last_post_body.lock().expect("hits lock") = body.to_string();
            ("200 OK".into(), html, html_page("<p>final-post-ok</p>"))
        }
        ("GET", "/post303-form") => (
            "200 OK".into(),
            html,
            html_page(
                "<form style=\"display:block\" action=\"/echo-post303\" method=\"post\">\
                 <div style=\"height:60px\"><input type=\"submit\" name=\"go\" value=\"Go303\"></div>\
                 </form>",
            ),
        ),
        ("POST", "/echo-post303") => (
            "303 See Other".into(),
            format!("{html}location: /echo-get\r\n"),
            b"redirecting".to_vec(),
        ),
        ("GET", "/xsite-get-form") => (
            "200 OK".into(),
            html,
            html_page(&format!(
                "<form style=\"display:block\" action=\"http://localhost:{port}/echo-get\" method=\"get\">\
                 {}\
                 {}\
                 </form>",
                band("<input name=\"q\" style=\"display:block;width:200px;height:40px\">"),
                band("<input type=\"submit\" name=\"go\" value=\"Go\">"),
            )),
        ),
        ("GET", "/get-fail-form") => (
            "200 OK".into(),
            html,
            html_page(&format!(
                "<form style=\"display:block\" action=\"http://127.0.0.1:{dead_port}/echo-get\" method=\"get\">\
                 {}\
                 {}\
                 </form>",
                band("<input name=\"q\" style=\"display:block;width:200px;height:40px\">"),
                band("<input type=\"submit\" name=\"go\" value=\"Go\">"),
            )),
        ),
        _ => ("404 Not Found".into(), html, Vec::new()),
    }
}

fn start_server() -> (u16, Arc<Hits>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let dead_port = {
        let probe = TcpListener::bind("127.0.0.1:0").expect("bind dead");
        probe.local_addr().expect("addr").port()
    };
    let hits = Arc::new(Hits::default());
    let thread_hits = Arc::clone(&hits);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let hits = Arc::clone(&thread_hits);
            std::thread::spawn(move || {
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                let mut leftover: Vec<u8> = Vec::new();
                let mut buf = [0u8; 4096];
                loop {
                    while !leftover.windows(4).any(|w| w == b"\r\n\r\n") {
                        match stream.read(&mut buf) {
                            Ok(0) | Err(_) => return,
                            Ok(n) => leftover.extend_from_slice(&buf[..n]),
                        }
                    }
                    let Some(end) = leftover.windows(4).position(|w| w == b"\r\n\r\n") else {
                        return;
                    };
                    let head = String::from_utf8_lossy(&leftover[..end]).into_owned();
                    let content_length: usize = head
                        .lines()
                        .find(|line| line.to_ascii_lowercase().starts_with("content-length:"))
                        .and_then(|line| line.split(':').nth(1))
                        .and_then(|value| value.trim().parse().ok())
                        .unwrap_or(0);
                    while leftover.len() < end + 4 + content_length {
                        match stream.read(&mut buf) {
                            Ok(0) | Err(_) => return,
                            Ok(n) => leftover.extend_from_slice(&buf[..n]),
                        }
                    }
                    let request: Vec<u8> = leftover.drain(..end + 4 + content_length).collect();
                    let request_text = String::from_utf8_lossy(&request).into_owned();
                    let mut parts = request_text.splitn(2, "\r\n\r\n");
                    let head = parts.next().unwrap_or_default();
                    let body = parts.next().unwrap_or_default();
                    let mut head_parts = head.split_whitespace();
                    let method = head_parts.next().unwrap_or("GET").to_string();
                    let path = head_parts.next().unwrap_or("/").to_string();
                    let cookie = head
                        .lines()
                        .find(|line| line.to_ascii_lowercase().starts_with("cookie:"))
                        .map(|line| line[("cookie:").len()..].trim().to_string())
                        .unwrap_or_default();
                    hits.cookies
                        .lock()
                        .expect("hits lock")
                        .push((path.clone(), cookie));
                    let (status, headers, response_body) =
                        respond(&path, &method, body, &hits, port, dead_port);
                    let response_head = format!(
                        "HTTP/1.1 {status}\r\n{headers}content-length: {}\r\n\r\n",
                        response_body.len()
                    );
                    if stream.write_all(response_head.as_bytes()).is_err()
                        || stream.write_all(&response_body).is_err()
                    {
                        return;
                    }
                    if head.to_ascii_lowercase().contains("connection: close") {
                        return;
                    }
                }
            });
        }
    });
    (port, hits)
}

fn url(port: u16, path: &str) -> String {
    format!("http://127.0.0.1:{port}{path}")
}

fn shell() -> ShellApp {
    ShellApp::new(
        WindowConfig {
            ephemeral: true,
            ..WindowConfig::default()
        },
        fixture_by_name("alpha").expect("alpha fixture"),
    )
    .expect("shell app")
}

fn settle_nav(app: &mut ShellApp) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while app.navigation_in_flight() {
        let _ = app.poll_renderer();
        assert!(Instant::now() < deadline, "navigation did not settle");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn open(app: &mut ShellApp, url: &str) {
    app.navigate_to(url).expect("navigate");
    settle_nav(app);
    assert_eq!(app.navigation_error(), None, "{url}");
}

fn wait_until(app: &mut ShellApp, ready: impl Fn(&ShellApp) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let _ = app.poll_renderer();
        if ready(app) {
            return;
        }
        assert!(Instant::now() < deadline, "condition never became true");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Band click points (see `band`): mid-band and
/// first-line (checkbox/submit rows) variants.
const fn mid(band_index: f32) -> (f32, f32) {
    (30.0, 38.0 + 60.0 * band_index)
}
const fn line_point(band_index: f32, x: f32) -> (f32, f32) {
    (x, 18.0 + 60.0 * band_index)
}

/// `(ink pixels, min-y, max-y)` in a frame rectangle.
fn ink_stats_in(
    app: &ShellApp,
    x0: usize,
    y0: usize,
    x1: usize,
    y1: usize,
) -> (usize, usize, usize) {
    let frame = app.frame();
    let (mut count, mut min_y, mut max_y) = (0usize, usize::MAX, 0usize);
    for y in y0..y1.min(frame.height() as usize) {
        for x in x0..x1.min(frame.width() as usize) {
            let p: Pixel = frame.pixels()[y * frame.width() as usize + x];
            if p[3] > 0 && (p[0] < 200 || p[1] < 200 || p[2] < 200) {
                count += 1;
                min_y = min_y.min(y);
                max_y = max_y.max(y);
            }
        }
    }
    (count, min_y, max_y)
}

#[test]
fn typing_and_enter_submits_get() {
    let (port, hits) = start_server();
    let mut app = shell();
    open(&mut app, &url(port, "/search-form"));

    let (x, y) = mid(0.0);
    app.click_at(x, y);
    assert!(app.field_focused(), "clicking the text input must focus it");

    app.type_into_field("hello world");
    app.press_field_key(FieldKey::Enter);

    let target_prefix = url(port, "/echo-get");
    wait_until(&mut app, |app| {
        app.current_url().starts_with(&target_prefix)
    });
    let recorded = hits.gets.lock().expect("hits lock").clone();
    assert!(
        recorded
            .iter()
            .any(|path| path.contains("/echo-get?q=hello+world")),
        "GET submission must carry the typed field: {recorded:?}"
    );
}

#[test]
fn tab_password_post_and_submit_button() {
    let (port, hits) = start_server();
    let mut app = shell();
    open(&mut app, &url(port, "/post-form"));

    // User field: type, then Tab to password.
    let (x, y) = mid(0.0);
    app.click_at(x, y);
    assert!(app.field_focused());
    app.type_into_field("alice");
    app.press_field_key(FieldKey::Tab { reverse: false });
    app.type_into_field("secret");

    // Password masking: inside the pw content box the ink
    // is six small bullet dots (short, sparse), not the
    // full-height letters of "secret" — compare inside the
    // user box above (five real letters). Insets exclude
    // the box borders and the pw focus ring.
    // Insets sit strictly inside the input boxes (borders
    // at their edges). Left of the caret, bullet dots ink
    // a few rows tall where letters ink the full x-height
    // plus ascenders; total ink is sparser too. The boxes
    // sit at the UA body margin (8px, M3-41), so the
    // insets are offset by that margin from the page edge.
    let (user_count, user_top, user_bottom) = ink_stats_in(&app, 12, 12, 38, 44);
    let (pw_count, pw_top, pw_bottom) = ink_stats_in(&app, 12, 69, 38, 101);
    assert!(user_count > 0 && pw_count > 0, "both fields must draw ink");
    assert!(
        pw_bottom - pw_top < user_bottom - user_top,
        "masked bullets ink height {} must be below letter height {}",
        pw_bottom - pw_top,
        user_bottom - user_top
    );
    let (user_all, _, _) = ink_stats_in(&app, 12, 12, 204, 44);
    let (pw_all, _, _) = ink_stats_in(&app, 12, 69, 204, 101);
    assert!(
        pw_all < user_all,
        "masked bullets ink {pw_all} must be sparser than letter ink {user_all}"
    );

    // Tab to checkbox, Space toggles it on.
    app.press_field_key(FieldKey::Tab { reverse: false });
    app.press_field_key(FieldKey::Space);
    // Tab to radio A, Space checks it (unchecking B).
    app.press_field_key(FieldKey::Tab { reverse: false });
    app.press_field_key(FieldKey::Space);

    // Click the submit button (band 6 first line).
    let (sx, sy) = line_point(6.0, 20.0);
    app.click_at(sx, sy);

    let target_prefix = url(port, "/echo-post");
    wait_until(&mut app, |app| {
        app.current_url().starts_with(&target_prefix)
    });
    let body = hits.last_post_body.lock().expect("hits lock").clone();
    for expected in [
        "user=alice",
        "pw=secret",
        "agree=yes",
        "choice=a",
        "color=g",
        "note=hello",
        "go=Send",
    ] {
        assert!(
            body.contains(expected),
            "POST body {body:?} must contain {expected}"
        );
    }
    assert!(
        !body.contains("choice=b"),
        "radio A must replace B in the submission: {body:?}"
    );
    // Same-site POST sends the Strict cookie the form page set.
    let cookie = recorded_cookie(&hits, "/echo-post").unwrap_or_default();
    assert!(
        cookie.contains("strict=1"),
        "same-site POST must send Strict cookies: {cookie:?}"
    );
}

#[test]
fn cross_site_post_withholds_strict_and_isolates_renderer() {
    let (port, hits) = start_server();
    let mut app = shell();
    // Plant a Strict cookie for 127.0.0.1 via /post-form
    // (its response sets it), then leave without submitting.
    open(&mut app, &url(port, "/post-form"));
    open(&mut app, &url(port, "/xsite-form"));
    let before = app.renderer_count();

    let (x, y) = mid(0.0);
    app.click_at(x, y);
    assert!(app.field_focused());
    app.type_into_field("eve");
    let (sx, sy) = line_point(1.0, 20.0);
    app.click_at(sx, sy);

    let target_prefix = format!("http://localhost:{port}/echo-post");
    wait_until(&mut app, |app| {
        app.current_url().starts_with(&target_prefix)
    });
    // Cross-site POST to localhost must withhold the
    // 127.0.0.1 Strict cookie.
    let cookie = recorded_cookie(&hits, "/echo-post").unwrap_or_default();
    assert!(
        !cookie.contains("strict=1"),
        "cross-site POST must withhold Strict cookies: {cookie:?}"
    );
    // The destination site's page runs in its own renderer.
    assert!(
        app.renderer_count() > before,
        "cross-site POST must spawn the destination renderer (before {before}, now {})",
        app.renderer_count()
    );
    // Its Set-Cookie stored first-party: the follow-up link
    // click on the adopted page navigates and sends loc=1.
    app.click_at(30.0, 38.0);
    let after_prefix = format!("http://localhost:{port}/echo-after");
    wait_until(&mut app, |app| app.current_url().starts_with(&after_prefix));
    let cookie = recorded_cookie(&hits, "/echo-after").unwrap_or_default();
    assert!(
        cookie.contains("loc=1"),
        "first-party cookie from the POST response must send afterwards: {cookie:?}"
    );
}

#[test]
fn form_action_none_blocks_submission() {
    let (port, hits) = start_server();
    let mut app = shell();
    open(&mut app, &url(port, "/csp-form"));
    let (x, y) = mid(0.0);
    app.click_at(x, y);
    assert!(app.field_focused());
    app.type_into_field("x");
    app.press_field_key(FieldKey::Enter);
    // Give any (buggy) submission time to land, then prove
    // the page never moved and no GET was made.
    let deadline = Instant::now() + Duration::from_millis(1500);
    while Instant::now() < deadline {
        let _ = app.poll_renderer();
        std::thread::sleep(Duration::from_millis(25));
    }
    assert!(
        app.current_url().contains("/csp-form"),
        "form-action 'none' must keep the page put, at {}",
        app.current_url()
    );
    assert!(
        hits.gets.lock().expect("hits lock").is_empty(),
        "no GET submission may reach the echo endpoint"
    );
}

#[test]
fn failed_post_surfaces_an_error() {
    let (port, _) = start_server();
    let mut app = shell();
    open(&mut app, &url(port, "/post-fail-form"));
    let (sx, sy) = line_point(1.0, 20.0);
    app.click_at(sx, sy);
    wait_until(&mut app, |app| app.navigation_error().is_some());
}

#[test]
fn select_click_cycles_and_textarea_edits() {
    let (port, hits) = start_server();
    let mut app = shell();
    open(&mut app, &url(port, "/post-form"));

    // Select (band 4): click cycles the selection (g -> r
    // in this subset model), then ArrowDown cycles r -> g.
    let (x, y) = mid(4.0);
    app.click_at(x, y);
    assert!(app.field_focused(), "select must take focus");
    app.press_field_key(FieldKey::ArrowDown);

    // Textarea (band 5): click near the right end, append.
    let (tx, ty) = (190.0, mid(5.0).1);
    app.click_at(tx, ty);
    assert!(app.field_focused());
    app.type_into_field("!");

    // Submit by Enter in the textarea? No: Enter inserts a
    // newline there. Submit via the button (band 6).
    let (sx, sy) = line_point(6.0, 20.0);
    app.click_at(sx, sy);

    let target_prefix = url(port, "/echo-post");
    wait_until(&mut app, |app| {
        app.current_url().starts_with(&target_prefix)
    });
    let body = hits.last_post_body.lock().expect("hits lock").clone();
    assert!(
        body.contains("color=g"),
        "click cycle + ArrowDown must land back on g: {body:?}"
    );
    assert!(
        body.contains("note=hello%21"),
        "textarea edit must append at the caret: {body:?}"
    );
}

#[test]
fn cross_site_post_redirect_replays_in_destination_renderer() {
    let (port, hits) = start_server();
    let mut app = shell();
    // Plant the 127.0.0.1 Strict cookie, then open the
    // redirecting form on the same origin.
    open(&mut app, &url(port, "/post-form"));
    open(&mut app, &url(port, "/post-redir-form"));
    let before = app.renderer_count();

    let (x, y) = mid(0.0);
    app.click_at(x, y);
    assert!(app.field_focused());
    app.type_into_field("carol");
    let (sx, sy) = line_point(1.0, 20.0);
    app.click_at(sx, sy);

    // 307 cross-site: replayed as POST in localhost's
    // renderer, body intact, no 127 Strict cookie attached.
    let target_prefix = format!("http://localhost:{port}/echo-after");
    wait_until(&mut app, |app| {
        app.current_url().starts_with(&target_prefix)
    });
    let body = hits.last_post_body.lock().expect("hits lock").clone();
    assert!(
        body.contains("user=carol"),
        "307 must replay the body: {body:?}"
    );
    let cookie = recorded_cookie(&hits, "/echo-after").unwrap_or_default();
    assert!(
        !cookie.contains("strict=1"),
        "redirected POST must not carry the source origin's Strict cookie: {cookie:?}"
    );
    assert!(
        app.renderer_count() > before,
        "cross-site redirect must spawn the destination renderer"
    );
    // Follow-up link on the adopted page: loc (stored
    // first-party on localhost) sends; the 127 Strict
    // cookie still stays home (fail-closed chain).
    app.click_at(30.0, 38.0);
    let final_prefix = format!("http://localhost:{port}/echo-final");
    wait_until(&mut app, |app| app.current_url().starts_with(&final_prefix));
    let cookie = recorded_cookie(&hits, "/echo-final").unwrap_or_default();
    assert!(
        cookie.contains("loc=1"),
        "loc must send same-site afterwards: {cookie:?}"
    );
    assert!(
        !cookie.contains("strict=1"),
        "Strict must stay home: {cookie:?}"
    );
}

#[test]
fn same_site_post_redirect_303_lands_on_get() {
    let (port, hits) = start_server();
    let mut app = shell();
    open(&mut app, &url(port, "/post303-form"));
    let (sx, sy) = line_point(0.0, 20.0);
    app.click_at(sx, sy);
    let landed = url(port, "/echo-get");
    wait_until(&mut app, |app| app.current_url() == landed);
    let gets = hits.gets.lock().expect("hits lock").clone();
    assert!(
        gets.iter().any(|path| path == "/echo-get"),
        "303 must land as a bare GET: {gets:?}"
    );
}

#[test]
fn cross_site_get_withholds_strict_and_failed_get_surfaces() {
    let (port, hits) = start_server();
    let mut app = shell();
    open(&mut app, &url(port, "/post-form"));
    open(&mut app, &url(port, "/xsite-get-form"));
    let (x, y) = mid(0.0);
    app.click_at(x, y);
    assert!(app.field_focused());
    app.type_into_field("findme");
    app.press_field_key(FieldKey::Enter);
    let target_prefix = format!("http://localhost:{port}/echo-get");
    wait_until(&mut app, |app| {
        app.current_url().starts_with(&target_prefix)
    });
    let cookie = recorded_cookie(&hits, "/echo-get").unwrap_or_default();
    assert!(
        !cookie.contains("strict=1"),
        "cross-site GET form must withhold Strict cookies: {cookie:?}"
    );

    // Failed GET (dead port) surfaces an error, not silence.
    open(&mut app, &url(port, "/get-fail-form"));
    let (x, y) = mid(0.0);
    app.click_at(x, y);
    assert!(app.field_focused());
    app.type_into_field("x");
    app.press_field_key(FieldKey::Enter);
    wait_until(&mut app, |app| app.navigation_error().is_some());
}

#[test]
fn bounce_back_redirect_withholds_strict() {
    let (port, hits) = start_server();
    let mut app = shell();
    // Plant the 127.0.0.1 Strict cookie, then submit cross-site
    // to a partner that 303s back to the submitting origin.
    open(&mut app, &url(port, "/post-form"));
    open(&mut app, &url(port, "/bounce-form"));
    let (x, y) = mid(0.0);
    app.click_at(x, y);
    assert!(app.field_focused());
    app.type_into_field("carol");
    let (sx, sy) = line_point(1.0, 20.0);
    app.click_at(sx, sy);

    let landed = url(port, "/echo-after303");
    wait_until(&mut app, |app| app.current_url() == landed);
    let cookie = recorded_cookie(&hits, "/echo-after303").unwrap_or_default();
    assert!(
        !cookie.contains("strict=1"),
        "A->B->A bounce must not resend A's Strict cookies: {cookie:?}"
    );
}

#[test]
fn bounce_back_307_replay_withholds_strict_and_keeps_body() {
    let (port, hits) = start_server();
    let mut app = shell();
    open(&mut app, &url(port, "/post-form"));
    open(&mut app, &url(port, "/bounce307-form"));
    let (x, y) = mid(0.0);
    app.click_at(x, y);
    assert!(app.field_focused());
    app.type_into_field("dave");
    let (sx, sy) = line_point(1.0, 20.0);
    app.click_at(sx, sy);

    let landed = url(port, "/echo-post-final");
    wait_until(&mut app, |app| app.current_url() == landed);
    let body = hits.last_post_body.lock().expect("hits lock").clone();
    assert!(
        body.contains("user=dave"),
        "307 replay must keep the browser's own body: {body:?}"
    );
    let cookie = recorded_cookie(&hits, "/echo-post-final").unwrap_or_default();
    assert!(
        !cookie.contains("strict=1"),
        "A->B->A 307 replay must not send A's Strict cookies: {cookie:?}"
    );
}

/// Rendered-output evidence capture (as in `window_links`):
/// writes the post-form page as a PNG to
/// `$SPIRAL_SCREENSHOT_OUT`.
#[test]
#[ignore = "evidence capture only; run explicitly with SPIRAL_SCREENSHOT_OUT set"]
fn capture_forms_screenshot() {
    let (port, _) = start_server();
    let mut app = shell();
    open(&mut app, &url(port, "/post-form"));
    // Fill the form so the evidence shows live values:
    // user text, masked password, checked box.
    let (x, y) = mid(0.0);
    app.click_at(x, y);
    app.type_into_field("alice");
    app.press_field_key(FieldKey::Tab { reverse: false });
    app.type_into_field("secret");
    app.press_field_key(FieldKey::Tab { reverse: false });
    app.press_field_key(FieldKey::Space);
    let out = std::env::var("SPIRAL_SCREENSHOT_OUT").expect("SPIRAL_SCREENSHOT_OUT set");
    let png = spiral_render::encode_png(app.frame()).expect("PNG encodes");
    std::fs::write(&out, png).expect("screenshot written");
}
