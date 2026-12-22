//! Dev-only real-site corpus harness (task M3-06).
//!
//! Drives the windowed shell's own navigate path
//! (`ShellApp::navigate_to` + `poll_renderer`, the calls the
//! winit loop makes) against a named corpus of real
//! websites (`corpus.tsv` beside this crate). Pages are
//! recorded snapshots of the named sites served from a
//! loopback fixture server (see the crate README for why
//! snapshots rather than live fetches), so every run is
//! hermetic and reproducible. Each entry passes when:
//!
//! 1. the navigation presents a frame (no navigation error),
//! 2. the document title reported by the renderer contains
//!    the expected substring (case-insensitive), and
//! 3. in-page find locates the expected text marker at
//!    least once in the renderer's DOM.
//!
//! That is the M3 gate's "named corpus with a published
//! pass rate": the rate is `TOTAL` below, and `baseline.tsv`
//! freezes the measured per-site outcomes so a later run
//! that breaks a previously-passing site exits non-zero.
//! Regenerate it only when recording a new measured
//! baseline, with the change described in the task Result.
//! Layout-level pixel correctness is `tests/layout-wpt`'s
//! job; this harness proves the real binary path end to
//! end (fetch via broker → parse → scripts → layout →
//! frame, plus IPC find over the renderer's DOM).

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use spiral_browser::{fixture_by_name, ShellApp, WindowConfig};

/// Per-entry navigation bound (mirrors the shell worker's
/// 30s navigation timeout).
const ENTRY_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug)]
struct Entry {
    name: String,
    source_url: String,
    title_substring: String,
    marker: String,
}

#[derive(Debug)]
struct EntryResult {
    name: String,
    passed: bool,
    detail: String,
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    let flag_write_baseline = args.iter().any(|a| a == "--write-baseline");
    let verbose = args.iter().any(|a| a == "--verbose");

    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let entries = match load_corpus(&root.join("corpus.tsv")) {
        Ok(entries) => entries,
        Err(e) => {
            eprintln!("real-site-corpus: {e}");
            return ExitCode::from(2);
        }
    };
    if entries.is_empty() {
        eprintln!("real-site-corpus: corpus.tsv has no entries");
        return ExitCode::from(2);
    }
    let pages_dir = root.join("pages");
    let port = match start_snapshot_server(&pages_dir) {
        Ok(port) => port,
        Err(e) => {
            eprintln!("real-site-corpus: {e}");
            return ExitCode::from(2);
        }
    };

    if !ensure_renderer_path_env() {
        eprintln!(
            "real-site-corpus: no built spiral-renderer found and auto-build failed; \
             build it first with: cargo build{} -p spiral-browser --bin spiral-renderer",
            if cfg!(debug_assertions) { "" } else { " --release" }
        );
        return ExitCode::from(2);
    }
    let alpha = match fixture_by_name("alpha") {
        Some(fixture) => fixture,
        None => {
            eprintln!("real-site-corpus: alpha fixture missing");
            return ExitCode::from(2);
        }
    };
    let mut app = match ShellApp::new(
        WindowConfig {
            ephemeral: true,
            ..WindowConfig::default()
        },
        alpha,
    ) {
        Ok(app) => app,
        Err(err) => {
            eprintln!("real-site-corpus: shell unavailable: {err}");
            return ExitCode::from(2);
        }
    };

    let mut results = Vec::new();
    for entry in &entries {
        let result = run_entry(&mut app, port, entry);
        println!(
            "{:<40} {:>4}/{:<4} {:5.1}%",
            entry.name,
            if result.passed { 1 } else { 0 },
            1,
            if result.passed { 100.0 } else { 0.0 }
        );
        if verbose || !result.passed {
            println!("  {} {}", if result.passed { "ok" } else { "FAIL" }, result.detail);
        }
        results.push(result);
    }
    let passed = results.iter().filter(|r| r.passed).count();
    let total = results.len();
    let overall = passed as f64 * 100.0 / total as f64;
    println!("{:<40} {:>4}/{:<4} {:5.1}%", "TOTAL", passed, total, overall);

    let baseline_path = root.join("baseline.tsv");
    if flag_write_baseline {
        match write_baseline(&baseline_path, &results) {
            Ok(()) => {
                println!("wrote baseline to {}", baseline_path.display());
                return ExitCode::SUCCESS;
            }
            Err(e) => {
                eprintln!("real-site-corpus: {e}");
                return ExitCode::from(2);
            }
        }
    }
    let baseline = match load_baseline(&baseline_path) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("real-site-corpus: {e}");
            return ExitCode::from(2);
        }
    };
    let problems = regressions(&results, &baseline);
    if problems.is_empty() {
        ExitCode::SUCCESS
    } else {
        for p in &problems {
            eprintln!("REGRESSION: {p}");
        }
        ExitCode::FAILURE
    }
}

/// Point the shell's renderer locator at the workspace-built
/// `spiral-renderer` binary when the environment does not
/// say where it is. This standalone crate has its own
/// `target/` dir, so the shell's executable-relative walk
/// (which finds the binary beside workspace-built test
/// executables) does not reach the workspace `target/` from
/// here. Same-profile first, then the other profile: the
/// renderer is the same code either way. When no built
/// renderer exists at all, build it (the accept command must
/// work from a clean tree — review round 2); returns whether
/// a usable binary was found or built.
fn ensure_renderer_path_env() -> bool {
    if std::env::var_os("SPIRAL_RENDERER_PATH").is_some_and(|v| !v.is_empty()) {
        return true;
    }
    let exe_name = if cfg!(windows) {
        "spiral-renderer.exe"
    } else {
        "spiral-renderer"
    };
    let profile = std::env::current_exe()
        .ok()
        .and_then(|exe| {
            exe.parent()
                .and_then(|dir| dir.file_name().map(|n| n.to_string_lossy().into_owned()))
        })
        .unwrap_or_else(|| "debug".to_string());
    let other = if profile == "release" { "debug" } else { "release" };
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let workspace_root = manifest_dir
        .parent()
        .and_then(|tests| tests.parent())
        .unwrap_or(manifest_dir);
    let mut roots = vec![workspace_root.join("target")];
    if let Some(target_dir) = std::env::var_os("CARGO_TARGET_DIR") {
        roots.push(PathBuf::from(target_dir));
    }
    let mut find_candidate = |roots: &Vec<PathBuf>| {
        for root in roots {
            for prof in [profile.as_str(), other] {
                let candidate = root.join(prof).join(exe_name);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
        None
    };
    if let Some(candidate) = find_candidate(&roots) {
        std::env::set_var("SPIRAL_RENDERER_PATH", &candidate);
        return true;
    }
    // Clean tree: build the renderer in this harness's own
    // profile rather than failing every entry on timeouts.
    eprintln!("real-site-corpus: building spiral-renderer ({profile})…");
    let mut command = std::process::Command::new("cargo");
    command
        .args(["build", "-p", "spiral-browser", "--bin", "spiral-renderer"])
        .current_dir(workspace_root);
    if profile == "release" {
        command.arg("--release");
    }
    match command.status() {
        Ok(status) if status.success() => match find_candidate(&roots) {
            Some(candidate) => {
                std::env::set_var("SPIRAL_RENDERER_PATH", &candidate);
                true
            }
            None => false,
        },
        _ => false,
    }
}

/// Loopback server for the recorded snapshots: `/<name>`
/// serves `pages/<name>.html`; anything else is a 404.
fn start_snapshot_server(pages_dir: &Path) -> Result<u16, String> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0")
        .map_err(|e| format!("binding snapshot server: {e}"))?;
    let port = listener
        .local_addr()
        .map_err(|e| format!("snapshot server addr: {e}"))?
        .port();
    let pages = pages_dir.to_path_buf();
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
                .trim_start_matches('/')
                .to_string();
            let (status, body) = match std::fs::read(pages.join(format!("{path}.html"))) {
                Ok(bytes) => ("200 OK", bytes),
                Err(_) => ("404 Not Found", b"not in corpus".to_vec()),
            };
            let mut response = format!(
                "HTTP/1.1 {status}\r\ncontent-type: text/html\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                body.len()
            )
            .into_bytes();
            response.extend_from_slice(&body);
            let _ = stream.write_all(&response);
        }
    });
    Ok(port)
}

/// Drive one corpus entry through the shell path.
fn run_entry(app: &mut ShellApp, port: u16, entry: &Entry) -> EntryResult {
    let fail = |detail: String| EntryResult {
        name: entry.name.clone(),
        passed: false,
        detail,
    };
    let url = format!("http://127.0.0.1:{port}/{}", entry.name);
    if let Err(err) = app.navigate_to(&url) {
        return fail(format!("navigate refused: {err}"));
    }
    let deadline = Instant::now() + ENTRY_TIMEOUT;
    let mut presented = false;
    while app.navigation_in_flight() {
        presented = app.poll_renderer() || presented;
        if app.navigation_error().is_some() {
            break;
        }
        if Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    presented = app.poll_renderer() || presented;
    if let Some(err) = app.navigation_error() {
        return fail(format!("navigation error: {err}"));
    }
    if !presented {
        return fail("no frame presented within timeout".to_string());
    }
    let title = app.document_title().unwrap_or_default();
    if !title
        .to_lowercase()
        .contains(&entry.title_substring.to_lowercase())
    {
        return fail(format!(
            "title {title:?} does not contain {:?}",
            entry.title_substring
        ));
    }
    let (_current, total) = app.find_text(&entry.marker);
    app.clear_find();
    if total == 0 {
        return fail(format!(
            "marker {:?} not found (title {title:?})",
            entry.marker
        ));
    }
    EntryResult {
        name: entry.name.clone(),
        passed: true,
        detail: format!(
            "snapshot of {}, title {title:?}, marker {:?} x{total}",
            entry.source_url, entry.marker
        ),
    }
}

fn load_corpus(path: &Path) -> Result<Vec<Entry>, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("reading {}: {e}", path.display()))?;
    let mut entries = Vec::new();
    for (lineno, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut fields = line.split('\t');
        let name = fields.next().unwrap_or_default().to_string();
        let source_url = fields.next().unwrap_or_default().to_string();
        let title = fields.next().unwrap_or_default().to_string();
        let marker = fields.next().unwrap_or_default().to_string();
        if name.is_empty() || source_url.is_empty() || title.is_empty() || marker.is_empty() {
            return Err(format!("malformed corpus line {}: {line:?}", lineno + 1));
        }
        entries.push(Entry {
            name,
            source_url,
            title_substring: title,
            marker,
        });
    }
    Ok(entries)
}

/// Baseline rows: `name<TAB>passed<TAB>total`.
fn load_baseline(path: &Path) -> Result<Vec<(String, usize, usize)>, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("reading baseline {}: {e}", path.display()))?;
    let mut rows = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut fields = line.split('\t');
        let name = fields.next().unwrap_or_default().to_string();
        let passed: usize = fields
            .next()
            .and_then(|f| f.parse().ok())
            .ok_or_else(|| format!("malformed baseline line: {line:?}"))?;
        let total: usize = fields
            .next()
            .and_then(|f| f.parse().ok())
            .ok_or_else(|| format!("malformed baseline line: {line:?}"))?;
        rows.push((name, passed, total));
    }
    Ok(rows)
}

fn write_baseline(path: &Path, results: &[EntryResult]) -> Result<(), String> {
    let mut out = String::new();
    out.push_str(
        "# Committed real-site corpus baseline (task M3-06). Columns:\n\
         # name<TAB>passed<TAB>total. Snapshots are re-recorded by\n\
         # hand (see README); regenerate with --write-baseline when\n\
         # recording a new measured run.\n",
    );
    for r in results {
        let passed = if r.passed { 1 } else { 0 };
        out.push_str(&format!("{}\t{}\t1\n", r.name, passed));
    }
    std::fs::write(path, out).map_err(|e| format!("writing baseline {}: {e}", path.display()))
}

fn regressions(results: &[EntryResult], baseline: &[(String, usize, usize)]) -> Vec<String> {
    let mut messages = Vec::new();
    let by_name: BTreeMap<&str, &(String, usize, usize)> =
        baseline.iter().map(|r| (r.0.as_str(), r)).collect();
    let mut seen = std::collections::HashSet::new();
    for result in results {
        seen.insert(result.name.as_str());
        match by_name.get(result.name.as_str()) {
            Some(row) => {
                let passed = if result.passed { 1 } else { 0 };
                if passed < row.1 {
                    messages.push(format!(
                        "{} regressed: {} passed, baseline {} ({})",
                        result.name, passed, row.1, result.detail
                    ));
                }
            }
            None => messages.push(format!(
                "{} is not in baseline.tsv (regenerate with --write-baseline)",
                result.name
            )),
        }
    }
    for row in baseline {
        if !seen.contains(row.0.as_str()) {
            messages.push(format!("{} vanished from corpus.tsv", row.0));
        }
    }
    messages
}
