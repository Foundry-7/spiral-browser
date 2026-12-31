//! Integration test: the retained post-first-paint event
//! loop (M3-71).
//!
//! Drives the shell's own navigate path headless against a
//! loopback server, then pumps the presented page's retained
//! loop the way the window's frame loop does (`pump_retained_loop`
//! + `poll_renderer`). Covered:
//!
//! - a post-paint `setTimeout` fires after presentation and
//!   mutates the presented frame;
//! - a click listener registered after load (from a timer
//!   that itself fires only post-paint) runs on a window
//!   click, and its mutation reaches the presented frame
//!   pixels (not only the renderer DOM find queries);
//! - a microtask queued by a post-paint click listener
//!   runs and repaints the presented frame;
//! - an element listener on the clicked band runs with the
//!   hit node (identity-cached live wrapper) as
//!   `event.target`;
//! - a click on a form control dispatches element click
//!   listeners before activation;
//! - a pump repaint landing during a click miss exchange
//!   (the pump was queued just before the click) reaches
//!   the presented frame, with no later pump needed;
//! - navigating retires the old loop: its interval never
//!   fires again on the new page;
//! - an infinite post-paint timer is budget-aborted without
//!   wedging the window.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::time::{Duration, Instant};

use spiral_browser::{fixture_by_name, ShellApp, WindowConfig};

/// Expected presented frame (M3-54): remote pages paint the
/// strip-subtracted viewport (1024x740 of the default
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

/// A page whose only script schedules a 2.5s timer — past
/// the load-phase pump budget (1s stages), so it can only
/// fire post-paint.
fn late_timer_page(app_text: &str) -> String {
    format!(
        "<html><head><title>Late Timer</title></head>\
         <body><div id=\"app\">{app_text}</div>\
         <script>setTimeout(() => {{ \
         document.getElementById('app').textContent = 'Late'; }}, 2500);</script>\
         </body></html>"
    )
}

/// A page whose click listener is itself registered by a
/// 2s timer — registered only after load, once a post-paint
/// pump has run.
fn late_click_page(app_text: &str) -> String {
    format!(
        "<html><head><title>Late Click</title></head>\
         <body><div id=\"band\" style=\"height:60px;background-color:#336699\">band</div>\
         <div id=\"app\">{app_text}</div>\
         <script>setTimeout(() => {{ \
         window.addEventListener('click', () => {{ \
         document.getElementById('app').textContent = 'Clicked'; }}); }}, 2000);</script>\
         </body></html>"
    )
}

/// A page whose click listener sits on the clicked band
/// itself and mutates `#app` through `event.target`.
fn element_click_page(app_text: &str) -> String {
    format!(
        "<html><head><title>Element Click</title></head>\
         <body><div id=\"band\" style=\"height:60px;background-color:#336699\">band</div>\
         <div id=\"app\">{app_text}</div>\
         <script>const band = document.getElementById('band'); \
         band.addEventListener('click', (event) => {{ \
         document.getElementById('app').textContent = \
         (event.target === band ? 'same:' : 'other:') + event.target.id; }});</script>\
         </body></html>"
    )
}

/// A page whose document and window click listeners report
/// `event.target` identity and id into `#doc` / `#win`.
fn document_click_page(doc_text: &str, win_text: &str) -> String {
    format!(
        "<html><head><title>Document Click</title></head>\
         <body><div id=\"band\" style=\"height:60px;background-color:#336699\">band</div>\
         <div id=\"doc\">{doc_text}</div><div id=\"win\">{win_text}</div>\
         <script>const band = document.getElementById('band'); \
         document.addEventListener('click', (event) => {{ \
         document.getElementById('doc').textContent = \
         'doc-' + (event.target === band ? 'same:' : 'other:') + event.target.id; }}); \
         window.addEventListener('click', (event) => {{ \
         document.getElementById('win').textContent = \
         'win-' + (event.target === band ? 'same:' : 'other:') + event.target.id; }});</script>\
         </body></html>"
    )
}

/// A page whose checkbox click listener mutates `#state`
/// through `event.target`, exercised on the form-control
/// `FieldClick` path.
fn field_click_page(state_text: &str) -> String {
    format!(
        "<html><head><title>Control Click</title></head>\
         <body><form style=\"display:block\" action=\"/echo-get\" method=\"get\">\
         <div style=\"height:60px\"><input type=\"checkbox\" id=\"cb\" name=\"agree\"> agree</div>\
         <span id=\"state\">{state_text}</span></form>\
         <script>document.getElementById('cb').addEventListener('click', (event) => {{ \
         document.getElementById('state').textContent = 'on:' + event.target.id; }});</script>\
         </body></html>"
    )
}

/// A page with a 100ms interval counting into `#app`, and a
/// plain successor page with no scripts.
fn tick_page() -> String {
    "<html><head><title>Tick</title></head>\
     <body><div id=\"app\">Tick 0</div>\
     <script>let n = 0; setInterval(() => { \
     n += 1; document.getElementById('app').textContent = 'Tick ' + n; }, 100);</script>\
     </body></html>"
        .to_string()
}

fn plain_page() -> String {
    "<html><head><title>Plain</title></head>\
     <body><div id=\"app\">PlainPage</div></body></html>"
        .to_string()
}

/// A page scheduling an infinite loop 2s out — past the
/// load-phase budgets, so it runs (and must abort) only
/// under a post-paint pump.
fn runaway_page() -> String {
    "<html><head><title>Runaway</title></head>\
     <body><div id=\"app\">Original</div>\
     <script>setTimeout(() => { while (true) {} }, 2000);</script>\
     </body></html>"
        .to_string()
}

/// A page whose load-time click listener queues a
/// microtask that mutates `#app` — the microtask exists
/// only post-paint (queued by the click), never at load.
fn microtask_page(app_text: &str) -> String {
    format!(
        "<html><head><title>Late Microtask</title></head>\
         <body><div id=\"band\" style=\"height:60px;background-color:#336699\">band</div>\
         <div id=\"app\">{app_text}</div>\
         <script>window.addEventListener('click', () => {{ \
         queueMicrotask(() => {{ \
         document.getElementById('app').textContent = 'Micro'; }}); }});</script>\
         </body></html>"
    )
}

fn start_server() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind server");
    let port = listener.local_addr().expect("server addr").port();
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
            let body = match path.as_str() {
                "/late-timer" => late_timer_page("Original"),
                "/late-click" => late_click_page("Waiting"),
                "/late-microtask" => microtask_page("Waiting"),
                "/element-click" => element_click_page("Waiting"),
                "/document-click" => document_click_page("doc:waiting", "win:waiting"),
                "/field-click" => field_click_page("off"),
                "/tick" => tick_page(),
                "/plain" => plain_page(),
                "/runaway" => runaway_page(),
                _ => String::new(),
            };
            let status = if body.is_empty() {
                "404 Not Found"
            } else {
                "200 OK"
            };
            let response = format!(
                "HTTP/1.1 {status}\r\ncontent-type: text/html\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(response.as_bytes());
        }
    });
    port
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

fn open(app: &mut ShellApp, url: &str) {
    app.navigate_to(url).expect("navigate");
    drive_until_presented(app);
    assert_eq!(app.navigation_error(), None, "{url}");
}

/// Drive retained-loop pumps (the window frame loop's
/// post-paint cadence) until `ready` holds or the deadline
/// passes (which fails the test).
fn pump_until(app: &mut ShellApp, ready: impl Fn(&mut ShellApp) -> bool, what: &str) {
    let deadline = Instant::now() + Duration::from_secs(25);
    loop {
        app.pump_retained_loop();
        let _ = app.poll_renderer();
        if ready(app) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "timed out pumping retained loop for {what} (url: {:?}, error: {:?})",
            app.current_url(),
            app.navigation_error()
        );
        assert!(
            app.navigation_error().is_none(),
            "navigation failed while pumping for {what}: {:?}",
            app.navigation_error()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn settle_nav(app: &mut ShellApp) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while app.navigation_in_flight() {
        let _ = app.poll_renderer();
        assert!(Instant::now() < deadline, "navigation did not settle");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn post_paint_timer_fires_and_mutates_the_presented_frame() {
    let port = start_server();
    let mut app = shell();
    open(&mut app, &url(port, "/late-timer"));

    // At presentation the timer has not fired: the frame is
    // the unmutated page.
    let original = expected_frame(late_timer_page("Original"));
    assert_eq!(
        app.frame().pixels(),
        original.pixels(),
        "first presented frame must not yet show the late timer's mutation"
    );

    pump_until(&mut app, |app| app.find_text("Late").1 == 1, "late timer");

    // The repaint frame may still be in flight when find
    // first sees the mutation; poll until the presented
    // pixels are the mutated page.
    let late = expected_frame(late_timer_page("Late"));
    let deadline = Instant::now() + Duration::from_secs(10);
    while app.frame().pixels() != late.pixels() {
        let _ = app.poll_renderer();
        assert!(
            Instant::now() < deadline,
            "presented frame never showed the late mutation"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        app.frame().pixels(),
        late.pixels(),
        "post-paint timer mutation must be what the shell presents"
    );
    assert_ne!(
        app.frame().pixels(),
        original.pixels(),
        "control: the late mutation differs from the presented-at-load page"
    );
}

#[test]
fn listener_registered_after_load_runs_on_a_window_click() {
    let port = start_server();
    let mut app = shell();
    open(&mut app, &url(port, "/late-click"));

    // Pump (letting the registering timer fire post-paint)
    // and click the band; clicks before registration are
    // harmless misses, so retry until the listener lands.
    let deadline = Instant::now() + Duration::from_secs(25);
    loop {
        app.pump_retained_loop();
        let _ = app.poll_renderer();
        if app.find_text("Clicked").1 == 1 {
            break;
        }
        app.click_at(20.0, 30.0);
        settle_nav(&mut app);
        let _ = app.poll_renderer();
        if app.find_text("Clicked").1 == 1 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "click listener never ran (error: {:?})",
            app.navigation_error()
        );
        assert_eq!(app.navigation_error(), None);
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(app.navigation_error(), None, "click listener must not fail");

    // The presented frame — not only the renderer DOM that
    // find queries over IPC — must show the mutation. Poll
    // until the click repaint is adopted on screen: this is
    // the assertion that catches a repaint frame dropped
    // while the click exchange held the in-flight flag.
    let clicked = expected_frame(late_click_page("Clicked"));
    let deadline = Instant::now() + Duration::from_secs(10);
    while app.frame().pixels() != clicked.pixels() {
        let _ = app.poll_renderer();
        assert!(
            Instant::now() < deadline,
            "presented frame never showed the click mutation"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        app.frame().pixels(),
        clicked.pixels(),
        "click listener mutation must be what the shell presents"
    );
}

#[test]
fn click_queued_microtask_mutates_the_presented_frame() {
    let port = start_server();
    let mut app = shell();
    open(&mut app, &url(port, "/late-microtask"));

    // At presentation the microtask has not been queued:
    // the frame is the unmutated page.
    let original = expected_frame(microtask_page("Waiting"));
    assert_eq!(
        app.frame().pixels(),
        original.pixels(),
        "first presented frame must not yet show the microtask mutation"
    );

    // Click the band: the window listener queues the
    // microtask post-paint. Dispatch drains it at its
    // microtask checkpoint and the repaint must reach the
    // presented frame; driving pumps as well covers a
    // microtask left pending for the next pump step.
    app.click_at(20.0, 30.0);
    settle_nav(&mut app);

    let micro = expected_frame(microtask_page("Micro"));
    let expected_pixels = micro.pixels().to_vec();
    pump_until(
        &mut app,
        |app| app.frame().pixels() == expected_pixels.as_slice(),
        "click-queued microtask",
    );
    assert_eq!(
        app.frame().pixels(),
        expected_pixels.as_slice(),
        "microtask mutation must be what the shell presents"
    );
    assert_ne!(
        app.frame().pixels(),
        original.pixels(),
        "control: the microtask mutation differs from the presented-at-load page"
    );
    assert_eq!(app.navigation_error(), None);
}

#[test]
fn element_click_listener_uses_hit_target_and_mutates_presented_frame() {
    let port = start_server();
    let mut app = shell();
    open(&mut app, &url(port, "/element-click"));

    let original = expected_frame(element_click_page("Waiting"));
    assert_eq!(
        app.frame().pixels(),
        original.pixels(),
        "first presented frame must not yet show the element click mutation"
    );

    app.click_at(200.0, 30.0);
    settle_nav(&mut app);
    pump_until(
        &mut app,
        |app| app.find_text("same:band").1 == 1,
        "element click listener",
    );

    let clicked = expected_frame(element_click_page("same:band"));
    let expected_pixels = clicked.pixels().to_vec();
    let deadline = Instant::now() + Duration::from_secs(10);
    while app.frame().pixels() != expected_pixels.as_slice() {
        let _ = app.poll_renderer();
        assert!(
            Instant::now() < deadline,
            "presented frame never showed the element listener mutation"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        app.frame().pixels(),
        expected_pixels.as_slice(),
        "element listener mutation must be what the shell presents"
    );
    assert_eq!(app.navigation_error(), None);
}

#[test]
fn element_click_on_text_inside_band_targets_the_element() {
    let port = start_server();
    let mut app = shell();
    open(&mut app, &url(port, "/element-click"));

    app.click_at(12.0, 10.0);
    settle_nav(&mut app);
    pump_until(
        &mut app,
        |app| app.find_text("same:band").1 == 1,
        "element click on band glyphs",
    );
    assert_eq!(app.find_text("same:band").1, 1);
    assert_eq!(app.find_text("other:").1, 0);
    assert_eq!(app.navigation_error(), None);
}

#[test]
fn document_and_window_click_listeners_target_the_hit_element() {
    let port = start_server();
    let mut app = shell();
    open(&mut app, &url(port, "/document-click"));

    app.click_at(12.0, 10.0);
    settle_nav(&mut app);
    pump_until(
        &mut app,
        |app| app.find_text("doc-same:band").1 == 1 && app.find_text("win-same:band").1 == 1,
        "document and window click listener targets",
    );
    assert_eq!(app.find_text("doc-same:band").1, 1);
    assert_eq!(app.find_text("win-same:band").1, 1);
    assert_eq!(app.find_text("other:").1, 0);
    assert_eq!(app.navigation_error(), None);
}

#[test]
fn control_click_dispatches_element_listeners_before_activation() {
    let port = start_server();
    let mut app = shell();
    open(&mut app, &url(port, "/field-click"));
    assert_eq!(app.find_text("off").1, 1);

    app.click_at(20.0, 18.0);
    settle_nav(&mut app);
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let _ = app.poll_renderer();
        if app.find_text("on:cb").1 == 1 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "control click listener never ran (error: {:?})",
            app.navigation_error()
        );
        assert_eq!(app.navigation_error(), None);
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(app.find_text("on:cb").1, 1);
    assert_eq!(app.navigation_error(), None);
}

#[test]
fn pump_repaint_landing_during_a_click_miss_reaches_the_presented_frame() {
    let port = start_server();
    let mut app = shell();
    open(&mut app, &url(port, "/late-timer"));

    // At presentation the timer has not fired: the frame is
    // the unmutated page.
    let original = expected_frame(late_timer_page("Original"));
    assert_eq!(
        app.frame().pixels(),
        original.pixels(),
        "first presented frame must not yet show the late timer's mutation"
    );

    // Let the 2.5s timer become due without driving any
    // pump: the retained loop only runs when the shell
    // pumps, so the due timer stays pending in the
    // renderer. (The timer was scheduled before the first
    // frame was presented, so waiting past its delay from
    // presentation guarantees it is due.)
    std::thread::sleep(Duration::from_millis(2800));

    // Queue one pump, then immediately click non-interactive
    // page area. The click's field probe blocks this thread
    // on the host worker, which is single-threaded: it
    // finishes the queued pump first (the timer fires and
    // the mutated frame is posted to the frame channel),
    // then answers the field probe, and only then does the
    // click set the in-flight flag and go out. The pump
    // frame therefore lands in the channel ahead of the
    // click-miss result, while the click exchange holds the
    // in-flight flag.
    app.pump_retained_loop();
    app.click_at(20.0, 30.0);
    settle_nav(&mut app);
    assert_eq!(app.navigation_error(), None, "click miss must not fail");

    // The renderer really did mutate (find queries its DOM),
    // so a stale presented frame here cannot be blamed on
    // the pump never running.
    assert_eq!(app.find_text("Late").1, 1);

    // The presented pixels must show the mutation without
    // any further pump: deliberately poll only. A later
    // pump would run nothing (the mutation already synced
    // back renderer-side), so the pixels can only arrive
    // via the pump frame posted during the click exchange.
    let late = expected_frame(late_timer_page("Late"));
    let expected_pixels = late.pixels().to_vec();
    let deadline = Instant::now() + Duration::from_secs(10);
    while app.frame().pixels() != expected_pixels.as_slice() {
        let _ = app.poll_renderer();
        assert!(
            Instant::now() < deadline,
            "presented frame never showed the pump mutation from the click exchange"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        app.frame().pixels(),
        expected_pixels.as_slice(),
        "pump mutation landing during a click exchange must be presented"
    );
    assert_ne!(
        app.frame().pixels(),
        original.pixels(),
        "control: the late mutation differs from the presented-at-load page"
    );
}

#[test]
fn navigation_retires_the_old_loop() {
    let port = start_server();
    let mut app = shell();
    open(&mut app, &url(port, "/tick"));

    // The interval runs post-paint: find sees a ticked value.
    pump_until(&mut app, |app| app.find_text("Tick 1").1 == 1, "first tick");

    // Navigate away (same origin, script-free page): the old
    // loop is retired with the old document.
    open(&mut app, &url(port, "/plain"));
    assert_eq!(app.find_text("PlainPage").1, 1);

    // Pump well past several old-interval periods: nothing
    // from the retired page may fire or mutate the new one.
    let until = Instant::now() + Duration::from_millis(700);
    while Instant::now() < until {
        app.pump_retained_loop();
        let _ = app.poll_renderer();
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        app.find_text("Tick").1,
        0,
        "retired loop's interval must never fire on the new page"
    );
    assert_eq!(app.find_text("PlainPage").1, 1);
    assert_eq!(app.navigation_error(), None);
}

#[test]
fn runaway_post_paint_timer_is_budget_aborted_without_wedging_the_window() {
    let port = start_server();
    let mut app = shell();
    open(&mut app, &url(port, "/runaway"));
    assert_eq!(app.find_text("Original").1, 1);

    // Drive pumps (a no-op while one is outstanding). The
    // 2s timer fires under a pump's execution deadline and
    // aborts there; that pump then resolves with a repaint —
    // while the shell thread itself never blocks (polls keep
    // returning promptly until the frame lands). Pumps that
    // ran nothing resolve silently, so the first presented
    // pump frame is the runaway's resolution, at least the
    // 2s delay plus the ~2s budget after pumping started.
    let pumping_started = Instant::now();
    let deadline = Instant::now() + Duration::from_secs(25);
    loop {
        app.pump_retained_loop();
        if app.poll_renderer() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "runaway post-paint pump never resolved (error: {:?})",
            app.navigation_error()
        );
        assert_eq!(app.navigation_error(), None);
        std::thread::sleep(Duration::from_millis(20));
    }
    let elapsed = pumping_started.elapsed();
    assert!(
        elapsed >= Duration::from_secs(3),
        "the firing pump must have waited out its deadline budget, resolved after {elapsed:?}"
    );
    assert_eq!(app.navigation_error(), None);
    assert_eq!(app.find_text("Original").1, 1);

    // The window is still navigable afterwards.
    open(&mut app, &url(port, "/plain"));
    assert_eq!(app.find_text("PlainPage").1, 1);
}
