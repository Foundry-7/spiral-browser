//! Integration test: a response is what its headers say it is, and a
//! load that brings no page says why (M3-59).
//!
//! Drives the shell and an agent session through real renderer
//! processes against a loopback server.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use spiral_browser::mcp::{located_renderer_program, AgentPageSession, AgentRendererConfig};
use spiral_browser::{
    fetch_and_render, fixture_by_name, render_html, McpSessionError, ShellApp, SliceError,
    WindowConfig,
};
use spiral_core::LoadFailure;
use spiral_net::EgressPolicy;

const SCRIPTED: &str = "<!doctype html><title>Page</title><p id=\"p\">Original</p>\
    <script>document.getElementById('p').textContent = 'Scri' + 'pted';</script>";

/// `(status, extra headers, body)` for a path.
fn respond(path: &str) -> (&'static str, &'static str, Vec<u8>) {
    let scripted = || SCRIPTED.as_bytes().to_vec();
    let ok = "200 OK";
    match path {
        "/html" => (ok, "content-type: text/html\r\n", scripted()),
        "/plain" => (ok, "content-type: text/plain\r\n", scripted()),
        "/bare" => (ok, "", scripted()),
        "/bare-nosniff" => (ok, "x-content-type-options: nosniff\r\n", scripted()),
        "/lines" => (
            ok,
            "content-type: text/plain; charset=iso-8859-1\r\n",
            b"first\n\n    caf\xe9 <b>&amp;\n".to_vec(),
        ),
        "/latin-header" => (
            ok,
            "content-type: text/html; charset=windows-1252\r\n",
            b"<meta charset=utf-8><title>caf\xe9</title>".to_vec(),
        ),
        "/latin-meta" => (
            ok,
            "content-type: text/html\r\n",
            b"<meta charset=windows-1252><title>caf\xe9</title>".to_vec(),
        ),
        "/bom" => (
            ok,
            "content-type: text/html; charset=windows-1252\r\n",
            b"\xef\xbb\xbf<title>caf\xc3\xa9</title>".to_vec(),
        ),
        // Two bytes that are one letter in UTF-8 and two here.
        "/two-letters" => (
            ok,
            "content-type: text/html; charset=windows-1252\r\n",
            b"<p>caf\xc3\xa9s</p>".to_vec(),
        ),
        "/missing" => (
            "404 Not Found",
            "content-type: text/html\r\n",
            b"<title>Lost</title><p>No such cat</p>".to_vec(),
        ),
        "/missing-empty" => ("404 Not Found", "", Vec::new()),
        "/files/report.pdf" => (
            ok,
            "content-type: application/pdf\r\n",
            b"%PDF-1.7 pretend".to_vec(),
        ),
        "/attached" => (
            ok,
            "content-type: text/html\r\n\
             content-disposition: attachment; filename=\"../../sly.html\"\r\n",
            scripted(),
        ),
        _ => ("404 Not Found", "", Vec::new()),
    }
}

fn serve(listener: TcpListener) {
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
            let mut received = Vec::new();
            let mut buf = [0u8; 4096];
            while !received.windows(4).any(|w| w == b"\r\n\r\n") {
                match stream.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => received.extend_from_slice(&buf[..n]),
                }
            }
            let request = String::from_utf8_lossy(&received).into_owned();
            let (status, headers, body) = respond(request.split_whitespace().nth(1).unwrap_or("/"));
            let head = format!(
                "HTTP/1.1 {status}\r\n{headers}content-length: {}\r\nconnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(&body);
        }
    });
}

fn start_server() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    serve(listener);
    port
}

fn url(port: u16, path: &str) -> String {
    format!("http://127.0.0.1:{port}{path}")
}

fn shell(downloads_dir: Option<PathBuf>) -> ShellApp {
    ShellApp::new(
        WindowConfig {
            ephemeral: true,
            downloads_dir,
            ..WindowConfig::default()
        },
        fixture_by_name("alpha").expect("alpha fixture"),
    )
    .expect("shell app")
}

fn settle(app: &mut ShellApp) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while app.navigation_in_flight() {
        let _ = app.poll_renderer();
        assert!(Instant::now() < deadline, "navigation did not settle");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn open(app: &mut ShellApp, url: &str) {
    app.navigate_to(url).expect("navigate");
    settle(app);
}

fn agent(port: u16, closed_port: u16) -> AgentPageSession {
    AgentPageSession::with_config(AgentRendererConfig {
        program: located_renderer_program(),
        runtime_dir: std::env::temp_dir().join(format!("spiral-agent-doc-{}", std::process::id())),
        profile_dir: None,
        cookie_store: None,
        broker_egress: Some(
            EgressPolicy::confined()
                .with_allowed_hosts(["127.0.0.1"])
                .with_allowed_ports([port, closed_port])
                .with_loopback_allowed(true),
        ),
    })
    .expect("agent session")
}

#[test]
fn only_html_is_parsed_and_scripted() {
    let port = start_server();
    let mut app = shell(None);
    for (path, words) in [("/html", "Scripted"), ("/bare", "Scripted")] {
        open(&mut app, &url(port, path));
        assert_eq!(app.navigation_error(), None, "{path}");
        assert_eq!(app.document_title().as_deref(), Some("Page"), "{path}");
        assert_eq!(app.find_text(words), (1, 1), "{path}");
    }
    let page = app.frame().pixels().to_vec();
    let scripted = SCRIPTED.replace(">Original<", ">Scripted<");
    // The remote page viewport subtracts the 28px status
    // strip (M3-54), so the expected frame is 1024x740.
    let dom = spiral_fmt::parse_html(&scripted).expect("parse scripted");
    let expected = spiral_browser::slice::render_dom_frame_view(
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
    .expect("render");
    assert_eq!(page, expected.renderer.pixels());
    for path in ["/plain", "/bare-nosniff"] {
        open(&mut app, &url(port, path));
        assert_eq!(app.navigation_error(), None, "{path}");
        assert_eq!(app.document_title().as_deref(), Some(""), "{path}");
        // The source is what shows, markup and all.
        assert_eq!(app.find_text("<script>").1, 1, "{path}");
        assert_eq!(app.find_text("Original").1, 1, "{path}");
        assert_ne!(app.frame().pixels(), page.as_slice(), "{path}");
    }
}

#[test]
fn plain_text_preserves_space_runs_and_tabs_in_laid_out_lines() {
    let headers =
        std::collections::HashMap::from([("content-type".to_string(), "text/plain".to_string())]);
    let dom = spiral_browser::slice::document_from_response(
        200,
        &headers,
        b"root\n  indented   run\n\ttabbed\n\t\tdeep <b>&amp;\n",
    )
    .expect("plain-text document");
    let frame = spiral_browser::slice::render_dom_frame_view(
        &dom,
        &spiral_fmt::Stylesheet::default(),
        &spiral_browser::slice::RenderImages::default(),
        &spiral_browser::slice::PageView::default(),
    )
    .expect("render plain text");

    fn collect<'a>(
        node: &'a spiral_gyre::LayoutNode,
        lines: &mut Vec<&'a spiral_gyre::TextLine>,
        left_paddings: &mut Vec<f32>,
    ) {
        lines.extend(node.lines.iter());
        left_paddings.push(node.box_model.padding.left);
        for child in &node.children {
            collect(child, lines, left_paddings);
        }
    }

    let mut lines = Vec::new();
    let mut left_paddings = Vec::new();
    collect(&frame.layout, &mut lines, &mut left_paddings);
    assert_eq!(
        lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>(),
        [
            "root",
            "  indented   run",
            "        tabbed",
            "                deep <b>&amp;",
        ]
    );
    assert!(left_paddings.into_iter().all(|padding| padding == 0.0));
    assert!(lines.iter().all(|line| line.x == lines[0].x));
}

#[test]
fn the_encoding_comes_from_the_mark_the_header_or_meta() {
    let port = start_server();
    let mut app = shell(None);
    for path in ["/latin-header", "/latin-meta", "/bom"] {
        open(&mut app, &url(port, path));
        assert_eq!(app.document_title().as_deref(), Some("café"), "{path}");
    }
}

#[test]
fn a_servers_error_page_is_shown_and_an_empty_one_explained() {
    let port = start_server();
    let mut app = shell(None);
    open(&mut app, &url(port, "/missing"));
    assert_eq!(app.navigation_error(), None);
    assert_eq!(app.document_title().as_deref(), Some("Lost"));
    assert_eq!(app.find_text("No such cat"), (1, 1));

    open(&mut app, &url(port, "/missing-empty"));
    assert!(app.navigation_error().is_some());
    assert_eq!(app.current_url(), url(port, "/missing-empty"));
    assert_eq!(app.find_text("has no page at this address"), (1, 1));
}

#[test]
fn a_failed_connection_explains_itself_and_retries() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    drop(listener);
    let mut app = shell(None);
    let before = app.frame().pixels().to_vec();
    let visits = app.history().len();
    open(&mut app, &url(port, "/html"));
    assert!(app.navigation_error().is_some());
    assert_ne!(app.frame().pixels(), before.as_slice(), "old page is gone");
    assert_eq!(app.current_url(), url(port, "/html"));
    assert_eq!(app.find_text("127.0.0.1 refused the connection"), (1, 1));
    assert_eq!(app.find_text("to try again").1, 1);
    assert_eq!(app.history().len(), visits, "a failure is not a visit");

    serve(TcpListener::bind(("127.0.0.1", port)).expect("rebind"));
    app.reload().expect("reload");
    settle(&mut app);
    assert_eq!(app.navigation_error(), None);
    assert_eq!(app.document_title().as_deref(), Some("Page"));

    // A plain server cannot answer a secure request.
    open(&mut app, &format!("https://127.0.0.1:{port}/html"));
    assert_eq!(app.find_text("could not make a secure connection").1, 1);
}

#[test]
fn files_are_offered_and_saved_only_when_asked() {
    let port = start_server();
    let dir = std::env::temp_dir().join(format!("spiral-doc-types-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("dir");
    let saved = || {
        let mut names: Vec<String> = std::fs::read_dir(&dir)
            .expect("read dir")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        names.sort();
        names
    };
    let mut app = shell(Some(dir.clone()));

    open(&mut app, &url(port, "/files/report.pdf"));
    assert_eq!(app.find_text("report.pdf").1, 1);
    assert_eq!(app.find_text("Nothing has been saved").1, 1);
    assert_eq!(saved(), Vec::<String>::new());
    app.download_current().expect("save");
    assert_eq!(saved(), ["report.pdf"]);
    assert_eq!(app.document_title().as_deref(), Some("File saved"));

    // The server's name is reduced to a plain one inside the folder.
    open(&mut app, &url(port, "/attached"));
    assert_eq!(app.find_text("Scripted"), (0, 0));
    let record = app.download_current().expect("save");
    assert_eq!(record.dest, dir.join("sly.html"));
    assert_eq!(saved(), ["report.pdf", "sly.html"]);
    assert_eq!(
        std::fs::read(dir.join("sly.html")).expect("read"),
        SCRIPTED.as_bytes()
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn agent_sessions_follow_the_same_rules() {
    let port = start_server();
    let closed = TcpListener::bind("127.0.0.1:0").expect("bind");
    let closed_port = closed.local_addr().expect("addr").port();
    drop(closed);
    let mut session = agent(port, closed_port);

    session.navigate(&url(port, "/plain")).await.expect("plain");
    let text = session.snapshot(None).await.expect("snapshot");
    assert!(text.contains("<script>"), "{text}");

    session.navigate(&url(port, "/lines")).await.expect("lines");
    let text = session.snapshot(None).await.expect("snapshot");
    assert!(text.contains("café <b>&amp;"), "{text}");

    let loaded = session
        .navigate(&url(port, "/missing"))
        .await
        .expect("an error page is a page");
    assert!(loaded.ends_with("(HTTP 404)"), "{loaded}");
    let text = session.snapshot(None).await.expect("snapshot");
    assert!(text.contains("No such cat"), "{text}");

    let err = session
        .navigate(&url(port, "/files/report.pdf"))
        .await
        .expect_err("a file is not a page");
    assert!(matches!(err, McpSessionError::Download { .. }), "{err:?}");
    assert!(err.to_string().contains("nothing was saved"), "{err}");

    let err = session
        .navigate(&url(closed_port, "/"))
        .await
        .expect_err("nothing listens there");
    assert!(
        matches!(
            err,
            McpSessionError::Load {
                cause: LoadFailure::Refused,
                ..
            }
        ),
        "{err:?}"
    );
}

#[tokio::test]
async fn the_png_slice_follows_type_and_encoding() {
    let port = start_server();
    let html = fetch_and_render(&url(port, "/html")).await.expect("html");
    let text = fetch_and_render(&url(port, "/plain")).await.expect("text");
    assert_ne!(html.png, text.png);
    let declared = fetch_and_render(&url(port, "/two-letters"))
        .await
        .expect("windows-1252");
    let render = |html: &str| render_html(html, "http://fixture/").expect("render").png;
    assert_eq!(declared.png, render("<p>caf\u{c3}\u{a9}s</p>"));
    assert_ne!(declared.png, render("<p>caf\u{e9}s</p>"));
    let err = fetch_and_render(&url(port, "/files/report.pdf"))
        .await
        .err()
        .expect("a file is not a page");
    assert!(matches!(err, SliceError::NotAPage(_)), "{err}");
}
