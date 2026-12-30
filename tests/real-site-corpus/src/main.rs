//! Dev-only real-site corpus harness (task M3-06; depth in M3-46).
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
//!    the expected substring (case-insensitive),
//! 3. in-page find locates the expected text marker at
//!    least once in the renderer's DOM,
//! 4. the presented frame's pixels match the reviewed
//!    reference in `references.tsv` (dimensions plus an
//!    FNV-1a hash over the RGBA buffer), so the drawn page
//!    — the site's own stylesheets and images applied —
//!    is compared, not merely its DOM text, and
//! 5. the retained event loop has been pumped after first
//!    paint (checks 2–4 read the post-pump state).
//!
//! Stylesheets and images are recorded with each snapshot
//! (`assets.tsv` plus `pages/assets/<site>/`, M3-46): the
//! fixture server rewrites each recorded subresource URL
//! in the served HTML to its loopback asset path, so the
//! renderer loads the site's real CSS and images without
//! any external dial. Script URLs rewrite to a fast 404
//! (scripts were never recorded; inline scripts still
//! run). Each entry gets a fresh `ShellApp`, so one wedged
//! navigation cannot poison the entries after it.
//!
//! The pass rate is `TOTAL` below; `baseline.tsv` freezes
//! the measured per-site outcomes and `references.tsv`
//! the drawn-page pixels, so a later run that breaks a
//! previously-passing site exits non-zero. Regenerate
//! either only when recording a new measured baseline,
//! with the change described in the task Result.
//! Layout-level pixel correctness for authored cases is
//! `tests/layout-wpt`'s job; this harness proves the real
//! binary path end to end (fetch via broker → parse →
//! scripts + subresources → layout → frame, plus IPC
//! find over the renderer's DOM).

use std::collections::{BTreeMap, HashSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use spiral_browser::{fixture_by_name, ShellApp, WindowConfig};

/// Per-entry navigation bound (mirrors the shell worker's
/// 30s navigation timeout, plus slack for the poll loop).
const ENTRY_TIMEOUT: Duration = Duration::from_secs(35);

#[derive(Debug)]
struct Entry {
    name: String,
    source_url: String,
    title_substring: String,
    marker: String,
}

/// One presented frame's identity: dimensions, FNV-1a
/// hash over the RGBA bytes, and distinct-colour count.
/// All four gate (the derived `PartialEq` compares the
/// count too), so a hash collision cannot pass with a
/// different page.
#[derive(Debug, Clone, PartialEq)]
struct FrameRef {
    width: u32,
    height: u32,
    hash: u64,
    unique_colours: usize,
}

#[derive(Debug)]
struct EntryResult {
    name: String,
    passed: bool,
    detail: String,
    frame: Option<FrameRef>,
}

/// One manifest row: replace `raw` URL text in the served
/// HTML with `replacement` (a loopback asset path, or the
/// fast-404 path for unrecorded/missing subresources).
#[derive(Debug, Clone)]
struct Rewrite {
    raw: String,
    replacement: String,
}

/// Recorded subresources (`assets.tsv`): per-site rewrites
/// (longest match first) plus local path → content type.
#[derive(Debug, Default)]
struct AssetManifest {
    by_site: BTreeMap<String, Vec<Rewrite>>,
    content_type_by_path: BTreeMap<String, String>,
    recorded_by_site: BTreeMap<String, (usize, usize)>,
    deferred_sites: HashSet<String>,
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    let flag_write_baseline = args.iter().any(|a| a == "--write-baseline");
    let flag_write_references = args.iter().any(|a| a == "--write-references");
    let verbose = args.iter().any(|a| a == "--verbose");
    let only_filter = args
        .windows(2)
        .find(|w| w[0] == "--only")
        .map(|w| w[1].clone());
    if only_filter.is_some() && (flag_write_baseline || flag_write_references) {
        eprintln!(
            "real-site-corpus: --only cannot be combined with --write-baseline/--write-references \
             (it would truncate the written file to one entry); rerun without --only"
        );
        return ExitCode::from(2);
    }

    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut entries = match load_corpus(&root.join("corpus.tsv")) {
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
    if let Some(filter) = &only_filter {
        entries.retain(|e| &e.name == filter);
        if entries.is_empty() {
            eprintln!("real-site-corpus: no corpus entry named {filter:?}");
            return ExitCode::from(2);
        }
    }
    let deferred_sites = match load_deferred_css(&root.join("deferred-css.tsv")) {
        Ok(sites) => sites,
        Err(e) => {
            eprintln!("real-site-corpus: {e}");
            return ExitCode::from(2);
        }
    };
    let manifest = match load_assets(&root.join("assets.tsv"), &deferred_sites) {
        Ok(manifest) => manifest,
        Err(e) => {
            eprintln!("real-site-corpus: {e}");
            return ExitCode::from(2);
        }
    };
    let pages_dir = root.join("pages");
    let (port, stats) =
        match start_snapshot_server(&pages_dir, Arc::new(manifest_for_server(&manifest))) {
            Ok(pair) => pair,
            Err(e) => {
                eprintln!("real-site-corpus: {e}");
                return ExitCode::from(2);
            }
        };

    if !ensure_renderer_path_env() {
        eprintln!(
            "real-site-corpus: no built spiral-renderer found and auto-build failed; \
             build it first with: cargo build{} -p spiral-browser --bin spiral-renderer",
            if cfg!(debug_assertions) {
                ""
            } else {
                " --release"
            }
        );
        return ExitCode::from(2);
    }
    let references = if flag_write_references {
        None
    } else {
        match load_references(&root.join("references.tsv")) {
            Ok(references) => Some(references),
            Err(e) => {
                eprintln!("real-site-corpus: {e}");
                return ExitCode::from(2);
            }
        }
    };

    let mut results = Vec::new();
    for entry in &entries {
        let before = stats.lock().map(|s| s.clone()).unwrap_or_default();
        let result = run_entry(port, entry, references.as_ref(), &manifest);
        let after = stats.lock().map(|s| s.clone()).unwrap_or_default();
        let asset_note = asset_delta_note(&before, &after);
        let result = EntryResult {
            detail: format!("{} | {}", result.detail, asset_note),
            ..result
        };
        println!(
            "{:<40} {:>4}/{:<4} {:5.1}%",
            entry.name,
            if result.passed { 1 } else { 0 },
            1,
            if result.passed { 100.0 } else { 0.0 }
        );
        if verbose || !result.passed {
            println!(
                "  {} {}",
                if result.passed { "ok" } else { "FAIL" },
                result.detail
            );
        }
        results.push(result);
    }
    let passed = results.iter().filter(|r| r.passed).count();
    let total = results.len();
    let overall = passed as f64 * 100.0 / total as f64;
    println!(
        "{:<40} {:>4}/{:<4} {:5.1}%",
        "TOTAL", passed, total, overall
    );

    if flag_write_references {
        let path = root.join("references.tsv");
        return match write_references(&path, &results) {
            Ok(()) => {
                println!("wrote references to {}", path.display());
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("real-site-corpus: {e}");
                ExitCode::from(2)
            }
        };
    }
    if flag_write_baseline {
        let path = root.join("baseline.tsv");
        return match write_baseline(&path, &results) {
            Ok(()) => {
                println!("wrote baseline to {}", path.display());
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("real-site-corpus: {e}");
                ExitCode::from(2)
            }
        };
    }
    let baseline = match load_baseline(&root.join("baseline.tsv")) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("real-site-corpus: {e}");
            return ExitCode::from(2);
        }
    };
    let problems = if only_filter.is_some() {
        let ran: Vec<&str> = results.iter().map(|r| r.name.as_str()).collect();
        let kept: Vec<&(String, usize, usize)> = baseline
            .iter()
            .filter(|row| ran.contains(&row.0.as_str()))
            .collect();
        let kept_owned: Vec<(String, usize, usize)> = kept.into_iter().cloned().collect();
        regressions(&results, &kept_owned)
    } else {
        regressions(&results, &baseline)
    };
    if problems.is_empty() {
        ExitCode::SUCCESS
    } else {
        for p in &problems {
            eprintln!("REGRESSION: {p}");
        }
        ExitCode::FAILURE
    }
}

/// Fresh shell for one entry (M3-46): a wedged navigation
/// in one entry must not refuse every later entry.
fn make_app() -> Result<ShellApp, String> {
    let alpha = fixture_by_name("alpha").ok_or_else(|| "alpha fixture missing".to_string())?;
    ShellApp::new(
        WindowConfig {
            ephemeral: true,
            ..WindowConfig::default()
        },
        alpha,
    )
    .map_err(|err| format!("shell unavailable: {err}"))
}

/// Drive one corpus entry through the shell path in a
/// fresh app: navigate, pump the retained loop, then
/// check title, find, and the drawn frame.
fn run_entry(
    port: u16,
    entry: &Entry,
    references: Option<&BTreeMap<String, FrameRef>>,
    manifest: &AssetManifest,
) -> EntryResult {
    let fail = |detail: String, frame: Option<FrameRef>| EntryResult {
        name: entry.name.clone(),
        passed: false,
        detail,
        frame,
    };
    let mut app = match make_app() {
        Ok(app) => app,
        Err(e) => return fail(e, None),
    };
    let url = format!("http://127.0.0.1:{port}/{}", entry.name);
    if let Err(err) = app.navigate_to(&url) {
        return fail(format!("navigate refused: {err}"), None);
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
        return fail(format!("navigation error: {err}"), None);
    }
    if !presented {
        return fail("no frame presented within timeout".to_string(), None);
    }
    // Retained loop (M3-71): timers scheduled at load run
    // after first paint when pumped; read the settled page.
    for _ in 0..6 {
        app.pump_retained_loop();
        for _ in 0..5 {
            app.poll_renderer();
            if Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    let title = app.document_title().unwrap_or_default();
    if !title
        .to_lowercase()
        .contains(&entry.title_substring.to_lowercase())
    {
        return fail(
            format!(
                "title {title:?} does not contain {:?}",
                entry.title_substring
            ),
            frame_ref_of(&app),
        );
    }
    let mut total_found = 0usize;
    for _ in 0..3 {
        let (_current, total) = app.find_text(&entry.marker);
        app.clear_find();
        total_found = total;
        if total > 0 {
            break;
        }
        app.poll_renderer();
        std::thread::sleep(Duration::from_millis(100));
    }
    if total_found == 0 {
        return fail(
            format!("marker {:?} not found (title {title:?})", entry.marker),
            frame_ref_of(&app),
        );
    }
    let frame = frame_ref_of(&app);
    if let Some(references) = references {
        match references.get(entry.name.as_str()) {
            Some(expected) if Some(expected) == frame.as_ref() => {}
            Some(expected) => {
                return fail(
                    format!(
                        "drawn frame {:?} differs from reference {expected:?} (title {title:?})",
                        frame.as_ref()
                    ),
                    frame,
                );
            }
            None => {
                return fail(
                    format!(
                        "{} is not in references.tsv (regenerate with --write-references)",
                        entry.name
                    ),
                    frame,
                );
            }
        }
    }
    let (css, images) = manifest
        .recorded_by_site
        .get(entry.name.as_str())
        .copied()
        .unwrap_or((0, 0));
    EntryResult {
        name: entry.name.clone(),
        passed: true,
        detail: format!(
            "snapshot of {}, title {title:?}, marker {:?} x{total_found}, frame {}x{} unique={} recorded css={css} images={images}",
            entry.source_url,
            entry.marker,
            frame.as_ref().map(|f| f.width).unwrap_or(0),
            frame.as_ref().map(|f| f.height).unwrap_or(0),
            frame.as_ref().map(|f| f.unique_colours).unwrap_or(0),
        ),
        frame,
    }
}

/// FNV-1a over the presented frame plus its colour count.
fn frame_ref_of(app: &ShellApp) -> Option<FrameRef> {
    let frame = app.frame();
    let (width, height) = (frame.width(), frame.height());
    if width == 0 || height == 0 {
        return None;
    }
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mut colours = HashSet::new();
    for pixel in frame.pixels() {
        for byte in pixel {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x100_0000_01b3);
        }
        colours.insert(
            (u32::from(pixel[0]) << 24)
                | (u32::from(pixel[1]) << 16)
                | (u32::from(pixel[2]) << 8)
                | u32::from(pixel[3]),
        );
    }
    Some(FrameRef {
        width,
        height,
        hash,
        unique_colours: colours.len(),
    })
}

/// Per-entry fixture-server traffic note: recorded assets
/// served 200, everything else (missing/scripts) 404.
fn asset_delta_note(
    before: &BTreeMap<String, (usize, usize)>,
    after: &BTreeMap<String, (usize, usize)>,
) -> String {
    let (mut ok, mut missed) = (0usize, 0usize);
    for (path, &(total_after, ok_after)) in after {
        if !path.starts_with("assets/") {
            continue;
        }
        let (total_before, ok_before) = before.get(path).copied().unwrap_or((0, 0));
        ok += ok_after.saturating_sub(ok_before);
        missed += (total_after.saturating_sub(total_before))
            .saturating_sub(ok_after.saturating_sub(ok_before));
    }
    format!("assets served ok={ok} missing={missed}")
}

fn manifest_for_server(manifest: &AssetManifest) -> AssetManifest {
    AssetManifest {
        by_site: manifest.by_site.clone(),
        content_type_by_path: manifest.content_type_by_path.clone(),
        recorded_by_site: BTreeMap::new(),
        deferred_sites: manifest.deferred_sites.clone(),
    }
}

/// Loopback server for the recorded snapshots: `/<name>`
/// serves `pages/<name>.html` with recorded subresource
/// URLs rewritten to loopback asset paths; `/assets/...`
/// serves the recorded bytes; anything else is a 404.
/// Every request is counted by path for the entry detail.
fn start_snapshot_server(
    pages_dir: &Path,
    manifest: Arc<AssetManifest>,
) -> Result<(u16, Arc<Mutex<BTreeMap<String, (usize, usize)>>>), String> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0")
        .map_err(|e| format!("binding snapshot server: {e}"))?;
    let port = listener
        .local_addr()
        .map_err(|e| format!("snapshot server addr: {e}"))?
        .port();
    let pages = pages_dir.to_path_buf();
    let stats: Arc<Mutex<BTreeMap<String, (usize, usize)>>> = Arc::new(Mutex::new(BTreeMap::new()));
    let thread_stats = Arc::clone(&stats);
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
            let raw_path = request
                .split_whitespace()
                .nth(1)
                .unwrap_or("/")
                .trim_start_matches('/');
            let path = raw_path.split('?').next().unwrap_or(raw_path).to_string();
            let (status, ctype, body) = serve_path(&path, &pages, &manifest);
            if let Ok(mut guard) = thread_stats.lock() {
                let row = guard.entry(path).or_insert((0, 0));
                row.0 += 1;
                if status == "200 OK" {
                    row.1 += 1;
                }
            }
            let mut response = format!(
                "HTTP/1.1 {status}\r\ncontent-type: {ctype}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                body.len()
            )
            .into_bytes();
            response.extend_from_slice(&body);
            let _ = stream.write_all(&response);
        }
    });
    Ok((port, stats))
}

fn serve_path(
    path: &str,
    pages_dir: &Path,
    manifest: &AssetManifest,
) -> (&'static str, &'static str, Vec<u8>) {
    if let Some(rest) = path.strip_prefix("assets/") {
        if rest == "__missing__" {
            return ("404 Not Found", "text/plain", b"not recorded".to_vec());
        }
        let local = format!("/assets/{rest}");
        let ctype = manifest
            .content_type_by_path
            .get(local.as_str())
            .map(String::as_str)
            .unwrap_or("application/octet-stream");
        return match std::fs::read(pages_dir.join("assets").join(rest)) {
            Ok(bytes) => ("200 OK", leak_ctype(ctype), bytes),
            Err(_) => ("404 Not Found", "text/plain", b"not in corpus".to_vec()),
        };
    }
    match std::fs::read(pages_dir.join(format!("{path}.html"))) {
        Ok(bytes) => {
            let mut text = String::from_utf8_lossy(&bytes).into_owned();
            if manifest.deferred_sites.contains(path) {
                // Deferred-CSS sites: the recorded sheets stay on
                // disk but are not served (linked sheets rewrite
                // to the fast 404 in load_assets; inline sheets
                // are blanked here). See deferred-css.tsv.
                text = strip_style_blocks(&text);
            }
            if let Some(rewrites) = manifest.by_site.get(path) {
                for rewrite in rewrites {
                    text = text.replace(&rewrite.raw, &rewrite.replacement);
                }
            }
            ("200 OK", "text/html", text.into_bytes())
        }
        Err(_) => ("404 Not Found", "text/plain", b"not in corpus".to_vec()),
    }
}

/// Content types come from the manifest's owned strings;
/// the page-handler needs a `&'static str`. The manifest
/// lives for the server thread's lifetime, so leak one
/// static copy per distinct type (a handful).
fn leak_ctype(ctype: &str) -> &'static str {
    match ctype {
        "text/css" => "text/css",
        "image/png" => "image/png",
        "image/jpeg" => "image/jpeg",
        "image/gif" => "image/gif",
        "image/svg+xml" => "image/svg+xml",
        "image/webp" => "image/webp",
        "image/avif" => "image/avif",
        "image/x-icon" | "image/vnd.microsoft.icon" => "image/x-icon",
        _ => "application/octet-stream",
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
    let other = if profile == "release" {
        "debug"
    } else {
        "release"
    };
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let workspace_root = manifest_dir
        .parent()
        .and_then(|tests| tests.parent())
        .unwrap_or(manifest_dir);
    let mut roots = vec![workspace_root.join("target")];
    if let Some(target_dir) = std::env::var_os("CARGO_TARGET_DIR") {
        roots.push(PathBuf::from(target_dir));
    }
    let find_candidate = |roots: &Vec<PathBuf>| {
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

/// Blank `<style>` block contents in served HTML (for
/// deferred-CSS sites, whose inline sheets exceed the
/// renderer navigation budget; see deferred-css.tsv).
fn strip_style_blocks(text: &str) -> String {
    let lower = text.to_ascii_lowercase();
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    let mut rest_lower = lower.as_str();
    loop {
        match rest_lower.find("<style") {
            Some(open) => {
                let after_tag = match rest[open..].find('>') {
                    Some(gt) => open + gt + 1,
                    None => break,
                };
                out.push_str(&rest[..after_tag]);
                match rest_lower[after_tag..].find("</style>") {
                    Some(close) => {
                        let content_end = after_tag + close;
                        out.push_str(&rest[content_end..content_end + 8]);
                        rest = &rest[content_end + 8..];
                        rest_lower = &rest_lower[content_end + 8..];
                    }
                    None => break,
                }
            }
            None => {
                out.push_str(rest);
                break;
            }
        }
    }
    out
}

fn load_corpus(path: &Path) -> Result<Vec<Entry>, String> {
    let text =
        std::fs::read_to_string(path).map_err(|e| format!("reading {}: {e}", path.display()))?;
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

/// Load `deferred-css.tsv`: sites whose recorded
/// stylesheets stay on disk but are not served (the
/// renderer navigation budget; see the file header).
fn load_deferred_css(path: &Path) -> Result<HashSet<String>, String> {
    let text =
        std::fs::read_to_string(path).map_err(|e| format!("reading {}: {e}", path.display()))?;
    let mut sites = HashSet::new();
    for (lineno, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut fields = line.split('\t');
        let site = fields.next().unwrap_or_default().to_string();
        let reason = fields.next().unwrap_or_default().to_string();
        if site.is_empty() || reason.is_empty() || fields.next().is_some() {
            return Err(format!(
                "malformed deferred-css line {}: {line:?}",
                lineno + 1
            ));
        }
        sites.insert(site);
    }
    Ok(sites)
}

/// Load `assets.tsv`: site, raw URL text, loopback path,
/// content type, kind. Empty path rewrites to the fast
/// 404 (`/assets/__missing__`): missing stylesheets and
/// images, every script (never recorded), and stylesheets
/// of deferred-CSS sites (recorded but not served).
fn load_assets(path: &Path, deferred_sites: &HashSet<String>) -> Result<AssetManifest, String> {
    let text =
        std::fs::read_to_string(path).map_err(|e| format!("reading {}: {e}", path.display()))?;
    let mut manifest = AssetManifest {
        deferred_sites: deferred_sites.clone(),
        ..AssetManifest::default()
    };
    for (lineno, line) in text.lines().enumerate() {
        let line = line.trim_end();
        if line.is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        let fields: Vec<&str> = line.split('\t').collect();
        if fields.len() != 5 {
            return Err(format!(
                "malformed assets line {} (want 5 tab fields): {line:?}",
                lineno + 1
            ));
        }
        let (site, raw, local, ctype, kind) =
            (fields[0], fields[1], fields[2], fields[3], fields[4]);
        if site.is_empty() || raw.is_empty() || kind.is_empty() {
            return Err(format!("malformed assets line {}: {line:?}", lineno + 1));
        }
        let replacement =
            if local.is_empty() || (deferred_sites.contains(site) && kind == "stylesheet") {
                "/assets/__missing__".to_string()
            } else {
                local.to_string()
            };
        manifest
            .by_site
            .entry(site.to_string())
            .or_default()
            .push(Rewrite {
                raw: raw.to_string(),
                replacement,
            });
        if !local.is_empty() {
            manifest
                .content_type_by_path
                .insert(local.to_string(), ctype.to_string());
            let row = manifest
                .recorded_by_site
                .entry(site.to_string())
                .or_insert((0, 0));
            match kind {
                "stylesheet" => row.0 += 1,
                "image" => row.1 += 1,
                _ => {}
            }
        }
    }
    for rewrites in manifest.by_site.values_mut() {
        rewrites.sort_by(|a, b| b.raw.len().cmp(&a.raw.len()));
    }
    Ok(manifest)
}

/// Parse one `references.tsv` data row (fields after the
/// name column: width, height, hash, unique colours).
/// Widths, heights and the colour count are decimal
/// strictly; the hash is hex strictly (an optional `0x`
/// prefix is accepted). Mixing the two parses up — a
/// digit-only hex hash read back as decimal — would make
/// the writer and reader disagree on a correctly drawn
/// page, so each column has exactly one radix.
fn parse_reference_fields(fields: &[&str], lineno: usize) -> Result<FrameRef, String> {
    let parse_decimal = |s: &str, what: &str| -> Result<u64, String> {
        s.parse::<u64>().map_err(|e| {
            format!(
                "references line {} {what} {s:?} is not decimal: {e}",
                lineno + 1
            )
        })
    };
    let parse_hex_hash = |s: &str| -> Result<u64, String> {
        let digits = s.strip_prefix("0x").unwrap_or(s);
        u64::from_str_radix(digits, 16)
            .map_err(|e| format!("references line {} hash {s:?} is not hex: {e}", lineno + 1))
    };
    let width = u32::try_from(parse_decimal(fields[1], "width")?).map_err(|e| {
        format!(
            "references line {} width {:?} out of range: {e}",
            lineno + 1,
            fields[1]
        )
    })?;
    let height = u32::try_from(parse_decimal(fields[2], "height")?).map_err(|e| {
        format!(
            "references line {} height {:?} out of range: {e}",
            lineno + 1,
            fields[2]
        )
    })?;
    let unique_colours = usize::try_from(parse_decimal(fields[4], "unique")?).map_err(|e| {
        format!(
            "references line {} unique {:?} out of range: {e}",
            lineno + 1,
            fields[4]
        )
    })?;
    Ok(FrameRef {
        width,
        height,
        hash: parse_hex_hash(fields[3])?,
        unique_colours,
    })
}

/// Format one `references.tsv` data row. The hash is
/// written as zero-padded hex (`{:016x}`), which
/// `parse_reference_fields` reads back as hex strictly.
fn format_reference_line(name: &str, frame: &FrameRef) -> String {
    format!(
        "{}\t{}\t{}\t{:016x}\t{}\n",
        name, frame.width, frame.height, frame.hash, frame.unique_colours
    )
}

/// Load `references.tsv`: name, width, height, FNV-1a hex
/// hash, unique-colour count (gate includes the count so
/// a hash collision cannot pass with a different page).
fn load_references(path: &Path) -> Result<BTreeMap<String, FrameRef>, String> {
    let text =
        std::fs::read_to_string(path).map_err(|e| format!("reading {}: {e}", path.display()))?;
    let mut references = BTreeMap::new();
    for (lineno, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let fields: Vec<&str> = line.split('\t').collect();
        if fields.len() != 5 {
            return Err(format!(
                "malformed references line {}: {line:?}",
                lineno + 1
            ));
        }
        let frame = parse_reference_fields(&fields, lineno)?;
        references.insert(fields[0].to_string(), frame);
    }
    Ok(references)
}

/// Render the full `references.tsv` contents for `results`.
/// Refuses any entry that did not pass (a run whose title
/// or marker checks failed must not silently pin that
/// failing frame as the new reference) and any entry with
/// no presented frame.
fn format_references(results: &[EntryResult]) -> Result<String, String> {
    let mut out = String::new();
    out.push_str(
        "# Committed corpus drawn-page references (task M3-46; refreshed M3-96\n\
         # with the CSS deferrals lifted). Columns:\n\
         # name<TAB>width<TAB>height<TAB>fnv1a_hex<TAB>unique_colours. The harness\n\
         # fails an entry whose presented frame differs. Regenerate: --write-references\n",
    );
    for r in results {
        if !r.passed {
            return Err(format!(
                "{} did not pass its title/marker checks ({}); refusing to write it as a reference",
                r.name, r.detail
            ));
        }
        match &r.frame {
            Some(frame) => out.push_str(&format_reference_line(&r.name, frame)),
            None => {
                return Err(format!(
                    "{} presented no frame; refusing to write an incomplete references.tsv",
                    r.name
                ));
            }
        }
    }
    Ok(out)
}

fn write_references(path: &Path, results: &[EntryResult]) -> Result<(), String> {
    let out = format_references(results)?;
    std::fs::write(path, out).map_err(|e| format!("writing references {}: {e}", path.display()))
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

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(hash: u64) -> FrameRef {
        FrameRef {
            width: 1024,
            height: 740,
            hash,
            unique_colours: 225,
        }
    }

    fn result(name: &str, passed: bool, frame: Option<FrameRef>) -> EntryResult {
        EntryResult {
            name: name.to_string(),
            passed,
            detail: "detail".to_string(),
            frame,
        }
    }

    #[test]
    fn reference_line_round_trips_digit_only_hash_as_hex() {
        // `0123456789012345` is valid both as decimal and
        // as hex; the writer emits it as hex (`{:016x}`),
        // so the reader must parse it as hex. Reading it
        // as decimal would make a correctly drawn page
        // fail the gate after regeneration.
        let expected = frame(0x0123_4567_8901_2345);
        let line = format_reference_line("digits", &expected);
        assert!(
            line.contains("\t0123456789012345\t"),
            "writer must emit the hash as padded hex: {line:?}"
        );
        let fields: Vec<&str> = line.trim_end().split('\t').collect();
        let parsed = parse_reference_fields(&fields, 0).expect("written row must parse");
        assert_eq!(parsed, expected);
        assert_ne!(parsed.hash, 123456789012345u64);
    }

    #[test]
    fn reference_line_round_trips_letter_hash_and_0x_prefix() {
        let expected = frame(0xc474_26c2_a41d_cb20);
        let line = format_reference_line("letters", &expected);
        let fields: Vec<&str> = line.trim_end().split('\t').collect();
        assert_eq!(
            parse_reference_fields(&fields, 0).expect("written row must parse"),
            expected
        );
        let prefixed = ["letters", "1024", "740", "0xc47426c2a41dcb20", "225"];
        assert_eq!(
            parse_reference_fields(&prefixed, 0).expect("0x-prefixed hash must parse as hex"),
            expected
        );
    }

    #[test]
    fn reference_decimal_columns_reject_hex() {
        for fields in [
            ["x", "0x400", "740", "0123456789012345", "225"].as_slice(),
            ["x", "1024", "0x2e4", "0123456789012345", "225"].as_slice(),
            ["x", "1024", "740", "0123456789012345", "e1"].as_slice(),
        ] {
            let err = parse_reference_fields(fields, 0)
                .expect_err("decimal columns must reject hex text");
            assert!(err.contains("not decimal"), "unexpected error: {err}");
        }
    }

    #[test]
    fn reference_hash_rejects_non_hex() {
        let fields = ["x", "1024", "740", "zzzz", "225"];
        let err = parse_reference_fields(&fields, 0).expect_err("hash must reject non-hex");
        assert!(err.contains("hash"), "unexpected error: {err}");
        assert!(err.contains("not hex"), "unexpected error: {err}");
    }

    #[test]
    fn format_references_refuses_failed_and_frameless_entries() {
        let failed = vec![result("bad", false, Some(frame(1)))];
        let err = format_references(&failed)
            .expect_err("a failed entry must not be written as a reference");
        assert!(err.contains("did not pass"), "unexpected error: {err}");

        let frameless = vec![result("none", true, None)];
        let err =
            format_references(&frameless).expect_err("a frameless entry must refuse to write");
        assert!(err.contains("no frame"), "unexpected error: {err}");
    }

    #[test]
    fn format_references_round_trips_passing_entries() {
        let results = vec![
            result("digits", true, Some(frame(0x0123_4567_8901_2345))),
            result("letters", true, Some(frame(0xc474_26c2_a41d_cb20))),
        ];
        let text = format_references(&results).expect("passing entries must format");
        let rows: Vec<&str> = text
            .lines()
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
            .collect();
        assert_eq!(rows.len(), 2, "rendered rows: {rows:?}");
        for (row, want) in rows.iter().zip(results.iter()) {
            let fields: Vec<&str> = row.split('\t').collect();
            assert_eq!(fields[0], want.name);
            assert_eq!(
                &parse_reference_fields(&fields, 0).expect("rendered row must parse"),
                want.frame.as_ref().expect("passing result carries a frame")
            );
        }
    }
}
