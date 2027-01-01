//! Integration test: downloads run off the window's thread
//! (M3-63).
//!
//! A loopback server serves the page once normally and then holds
//! the second request (the download) open after its first chunk
//! until the test releases it. Between those two points the window
//! still navigates to another page, so browsing carries on while the
//! file is arriving. Progress, cancellation (which leaves no partial
//! file), closing cleanup, the M3-21 no-overwrite rule and the
//! offered-file result page are covered here too.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use spiral_browser::{fixture_by_name, DownloadState, ShellApp, WindowConfig};

const TOTAL: usize = 4000;
const FIRST_CHUNK: usize = 100;

fn start_server() -> (u16, Arc<AtomicBool>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let release = Arc::new(AtomicBool::new(false));
    let page_hits = Arc::new(AtomicUsize::new(0));
    let slow_hits = Arc::new(AtomicUsize::new(0));
    let server_release = Arc::clone(&release);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { break };
            let release = Arc::clone(&server_release);
            let page_hits = Arc::clone(&page_hits);
            let slow_hits = Arc::clone(&slow_hits);
            std::thread::spawn(move || handle(stream, &release, &page_hits, &slow_hits));
        }
    });
    (port, release)
}

fn request_path(stream: &mut TcpStream) -> String {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut received = Vec::new();
    let mut buf = [0u8; 4096];
    while !received.windows(4).any(|window| window == b"\r\n\r\n") {
        match stream.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => received.extend_from_slice(&buf[..n]),
        }
    }
    let request = String::from_utf8_lossy(&received);
    request
        .split_whitespace()
        .nth(1)
        .unwrap_or("/")
        .split('?')
        .next()
        .unwrap_or("/")
        .to_string()
}

fn handle(
    mut stream: TcpStream,
    release: &AtomicBool,
    page_hits: &AtomicUsize,
    slow_hits: &AtomicUsize,
) {
    match request_path(&mut stream).as_str() {
        "/page" => {
            let hit = page_hits.fetch_add(1, Ordering::SeqCst) + 1;
            if hit == 1 {
                serve_html(&mut stream, "Page", "first page");
            } else {
                serve_slow(&mut stream, release, None);
            }
        }
        "/other" => serve_html(&mut stream, "Other", "other page"),
        "/file" => serve_file(&mut stream, "report.bin"),
        "/secondfile" => serve_file(&mut stream, "second.bin"),
        "/slowfile" => {
            let hit = slow_hits.fetch_add(1, Ordering::SeqCst) + 1;
            if hit == 1 {
                serve_file(&mut stream, "slow.bin");
            } else {
                serve_slow(&mut stream, release, Some("slow.bin"));
            }
        }
        _ => {
            let _ = stream.write_all(
                b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            );
        }
    }
}

fn serve_html(stream: &mut TcpStream, title: &str, body_text: &str) {
    let body =
        format!("<html><head><title>{title}</title></head><body><p>{body_text}</p></body></html>");
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\n\
         Connection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body.as_bytes());
    let _ = stream.flush();
}

fn serve_file(stream: &mut TcpStream, filename: &str) {
    let body = vec![b'f'; 2000];
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\n\
         Content-Disposition: attachment; filename=\"{filename}\"\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(&body);
    let _ = stream.flush();
}

fn serve_slow(stream: &mut TcpStream, release: &AtomicBool, filename: Option<&str>) {
    let disposition = filename.map_or_else(String::new, |name| {
        format!("Content-Disposition: attachment; filename=\"{name}\"\r\n")
    });
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\n\
         {disposition}Content-Length: {TOTAL}\r\nConnection: close\r\n\r\n"
    );
    if stream.write_all(head.as_bytes()).is_err() {
        return;
    }
    if stream.write_all(&[b'a'; FIRST_CHUNK]).is_err() {
        return;
    }
    let _ = stream.flush();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !release.load(Ordering::SeqCst) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    let _ = stream.write_all(&[b'b'; TOTAL - FIRST_CHUNK]);
    let _ = stream.flush();
}

fn url(port: u16, path: &str) -> String {
    format!("http://127.0.0.1:{port}{path}")
}

fn temp_downloads(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "spiral-background-downloads-{}-{name}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("downloads dir");
    dir
}

fn shell(downloads_dir: PathBuf) -> ShellApp {
    ShellApp::new(
        WindowConfig {
            ephemeral: true,
            downloads_dir: Some(downloads_dir),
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

fn wait_until(app: &mut ShellApp, label: &str, ready: impl Fn(&ShellApp) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let _ = app.poll_downloads();
        let _ = app.poll_renderer();
        if ready(app) {
            return;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {label}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn part_files(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir)
        .expect("read dir")
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.extension().is_some_and(|ext| ext == "part"))
        .collect()
}

#[test]
fn slow_download_leaves_the_window_free_to_navigate() {
    let (port, release) = start_server();
    let dir = temp_downloads("navigate");
    let mut app = shell(dir.clone());
    open(&mut app, &url(port, "/page"));
    assert_eq!(app.document_title().as_deref(), Some("Page"));

    app.start_download_current().expect("start download");
    wait_until(&mut app, "the first chunk", |app| {
        app.active_download()
            .is_some_and(|active| active.progress.bytes >= FIRST_CHUNK as u64)
    });
    let active = app.active_download().expect("active download");
    assert_eq!(active.filename, "page");
    assert_eq!(active.progress.total, Some(TOTAL as u64));
    assert!(
        app.status_line().contains("Downloading page"),
        "{}",
        app.status_line()
    );

    // The server holds the rest of the body; the window still moves
    // to another page and settles it while the file is in flight.
    open(&mut app, &url(port, "/other"));
    assert_eq!(app.document_title().as_deref(), Some("Other"));
    assert!(
        app.active_download().is_some(),
        "the download is still arriving"
    );
    assert!(
        !dir.join("page").exists(),
        "nothing lands before the transfer completes"
    );

    release.store(true, Ordering::SeqCst);
    wait_until(&mut app, "the download to finish", |app| {
        app.active_download().is_none()
    });
    let notice = app.last_download().expect("download notice");
    assert_eq!(notice.state, DownloadState::Complete);
    assert_eq!(notice.filename, "page");
    assert_eq!(notice.bytes, TOTAL as u64);
    assert_eq!(notice.dest.as_deref(), Some(dir.join("page").as_path()));
    assert_eq!(
        std::fs::read(dir.join("page")).expect("saved file").len(),
        TOTAL
    );
    assert!(part_files(&dir).is_empty());
    assert!(
        app.status_line().contains("Saved page"),
        "{}",
        app.status_line()
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cancelling_a_download_leaves_no_partial_file() {
    let (port, release) = start_server();
    let dir = temp_downloads("cancel");
    let mut app = shell(dir.clone());
    open(&mut app, &url(port, "/page"));

    app.start_download_current().expect("start download");
    wait_until(&mut app, "the first chunk", |app| {
        app.active_download()
            .is_some_and(|active| active.progress.bytes >= FIRST_CHUNK as u64)
    });
    assert!(
        !part_files(&dir).is_empty(),
        "the transfer writes to a .part file while in flight"
    );
    assert!(app.cancel_download(), "cancel stops the active download");
    wait_until(&mut app, "the cancel to land", |app| {
        app.active_download().is_none()
    });
    let notice = app.last_download().expect("download notice");
    assert_eq!(notice.state, DownloadState::Cancelled);
    assert!(!dir.join("page").exists(), "no destination file");
    assert!(
        part_files(&dir).is_empty(),
        "the cancelled .part file is removed"
    );
    assert!(
        app.status_line().contains("Download cancelled"),
        "{}",
        app.status_line()
    );
    release.store(true, Ordering::SeqCst);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn closing_the_window_during_a_download_cleans_up() {
    let (port, release) = start_server();
    let dir = temp_downloads("close");
    let mut app = shell(dir.clone());
    open(&mut app, &url(port, "/page"));

    app.start_download_current().expect("start download");
    wait_until(&mut app, "the first chunk", |app| {
        app.active_download()
            .is_some_and(|active| active.progress.bytes >= FIRST_CHUNK as u64)
    });
    assert!(!part_files(&dir).is_empty(), "a .part file exists");
    drop(app);
    assert!(!dir.join("page").exists(), "no destination file");
    assert!(
        part_files(&dir).is_empty(),
        "closing cancels and removes the .part file"
    );
    release.store(true, Ordering::SeqCst);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn background_download_never_overwrites_an_existing_file() {
    let (port, release) = start_server();
    let dir = temp_downloads("noclobber");
    std::fs::write(dir.join("page"), b"precious").expect("seed existing file");
    let mut app = shell(dir.clone());
    open(&mut app, &url(port, "/page"));

    app.start_download_current().expect("start download");
    wait_until(&mut app, "the first chunk", |app| {
        app.active_download()
            .is_some_and(|active| active.progress.bytes >= FIRST_CHUNK as u64)
    });
    release.store(true, Ordering::SeqCst);
    wait_until(&mut app, "the download to finish", |app| {
        app.active_download().is_none()
    });
    let notice = app.last_download().expect("download notice");
    assert_eq!(notice.state, DownloadState::Complete);
    assert_eq!(notice.dest.as_deref(), Some(dir.join("page (1)").as_path()));
    assert_eq!(
        std::fs::read(dir.join("page")).expect("original"),
        b"precious"
    );
    assert_eq!(
        std::fs::read(dir.join("page (1)")).expect("numbered").len(),
        TOTAL
    );
    assert!(part_files(&dir).is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn offered_file_background_download_shows_the_saved_page() {
    let (port, _release) = start_server();
    let dir = temp_downloads("offer");
    let mut app = shell(dir.clone());
    app.navigate_to(&url(port, "/file")).expect("navigate");
    settle_nav(&mut app);
    assert!(
        app.document_title()
            .unwrap_or_default()
            .contains("download"),
        "the file is offered, not shown"
    );
    assert!(!dir.join("report.bin").exists(), "nothing saved yet");

    app.start_download_current().expect("start download");
    wait_until(&mut app, "the offered download", |app| {
        app.active_download().is_none() && app.last_download().is_some()
    });
    let notice = app.last_download().expect("download notice");
    assert_eq!(notice.state, DownloadState::Complete);
    assert_eq!(notice.filename, "report.bin");
    assert_eq!(
        std::fs::read(dir.join("report.bin")).expect("saved").len(),
        2000
    );
    assert_eq!(app.document_title().as_deref(), Some("File saved"));
    assert!(part_files(&dir).is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn offered_download_does_not_hijack_a_newer_page() {
    let (port, release) = start_server();
    let dir = temp_downloads("offer-navigate");
    let mut app = shell(dir.clone());
    app.navigate_to(&url(port, "/slowfile")).expect("navigate");
    settle_nav(&mut app);
    assert!(
        app.document_title()
            .unwrap_or_default()
            .contains("file to download"),
        "the slow file is offered"
    );

    app.start_download_current().expect("start download");
    wait_until(&mut app, "the first chunk", |app| {
        app.active_download()
            .is_some_and(|active| active.progress.bytes >= FIRST_CHUNK as u64)
    });

    open(&mut app, &url(port, "/other"));
    assert_eq!(app.document_title().as_deref(), Some("Other"));

    release.store(true, Ordering::SeqCst);
    wait_until(&mut app, "the download to finish", |app| {
        app.active_download().is_none()
    });
    let notice = app.last_download().expect("download notice");
    assert_eq!(notice.state, DownloadState::Complete);
    assert_eq!(notice.filename, "slow.bin");
    assert_eq!(
        std::fs::read(dir.join("slow.bin")).expect("saved").len(),
        TOTAL
    );
    assert_eq!(app.current_url(), url(port, "/other"));
    assert_eq!(app.document_title().as_deref(), Some("Other"));
    assert!(
        app.status_line().contains("Saved slow.bin"),
        "{}",
        app.status_line()
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn offered_download_does_not_clobber_a_newer_offer() {
    let (port, release) = start_server();
    let dir = temp_downloads("offer-clobber");
    let mut app = shell(dir.clone());
    app.navigate_to(&url(port, "/slowfile")).expect("navigate");
    settle_nav(&mut app);
    assert!(
        app.document_title()
            .unwrap_or_default()
            .contains("file to download"),
        "the slow file is offered"
    );

    app.start_download_current().expect("start download");
    wait_until(&mut app, "the first chunk", |app| {
        app.active_download()
            .is_some_and(|active| active.progress.bytes >= FIRST_CHUNK as u64)
    });

    app.navigate_to(&url(port, "/secondfile"))
        .expect("navigate to second offer");
    settle_nav(&mut app);
    assert_eq!(app.current_url(), url(port, "/secondfile"));
    assert_eq!(
        app.document_title().as_deref(),
        Some("This is a file to download")
    );

    release.store(true, Ordering::SeqCst);
    wait_until(&mut app, "the first download to finish", |app| {
        app.active_download().is_none() && app.last_download().is_some()
    });
    let notice = app.last_download().expect("download notice");
    assert_eq!(notice.state, DownloadState::Complete);
    assert_eq!(notice.filename, "slow.bin");
    assert_eq!(app.current_url(), url(port, "/secondfile"));
    assert_eq!(
        app.document_title().as_deref(),
        Some("This is a file to download"),
        "the newer offer page stays on screen"
    );

    // The second offer is still intact: saving it uses its own
    // server-given name rather than a plain page download of its URL.
    app.start_download_current().expect("start second download");
    wait_until(&mut app, "the second download", |app| {
        app.active_download().is_none()
            && app
                .last_download()
                .is_some_and(|notice| notice.filename == "second.bin")
    });
    let second = app.last_download().expect("second notice");
    assert_eq!(second.state, DownloadState::Complete);
    assert_eq!(second.filename, "second.bin");
    assert_eq!(
        std::fs::read(dir.join("second.bin")).expect("saved").len(),
        2000
    );
    assert_eq!(app.document_title().as_deref(), Some("File saved"));
    let _ = std::fs::remove_dir_all(&dir);
}
