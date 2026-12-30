//! Upstream Speedometer 3.x attempt and measured blockers (task M3-101).
//!
//! The vendored upstream entry (`upstream/index.html` and the runner
//! modules pinned in `upstream/MANIFEST.txt`) is served from a loopback
//! fixture server and driven through the windowed shell path
//! (`ShellApp::navigate_to` -> per-site renderer -> broker -> frame,
//! the same path `tests/real-site-corpus` uses). The harness never
//! invents a score: it measures each surface the upstream runner needs
//! with authored probe pages through that same path, attempts the
//! upstream entry, and compares the measured surface set against the
//! committed `blockers.tsv`.
//!
//! Re-deferral is fail-closed: if every pinned blocker is still
//! missing (and the suite entry still cannot initialise), the harness
//! prints the named blockers and exits successfully as a verified
//! deferral. If a surface changes status, appears, or disappears, the
//! harness exits non-zero naming the drift instead of emitting a
//! score or silently accepting a stale deferral.

use std::collections::{BTreeMap, HashSet};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use spiral_browser::{fixture_by_name, ShellApp, WindowConfig};

/// Upstream Speedometer commit pinned by `upstream/MANIFEST.txt`.
pub const UPSTREAM_COMMIT: &str = "a9ba16a2e6536c0d0aa44d3af271154d96ba12d0";

const PROBE_TIMEOUT: Duration = Duration::from_secs(35);

const BLOCKERS_HEADER: &str =
    "# Measured Speedometer 3.x surface blockers (task M3-101). Columns:\n\
# surface<TAB>status<TAB>note. Status is ok, missing, blocked (the\n\
# vendored suite entry did not initialise) or initialised (it did).\n\
# The harness fails closed when the measured set differs from this\n\
# baseline; regenerate only when recording a new measured run with\n\
# --write-blockers and the change described in the task Result.\n";

/// Measured status of one required surface or the upstream entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SurfaceStatus {
    Ok,
    Missing,
    Blocked,
    Initialised,
}

impl SurfaceStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            SurfaceStatus::Ok => "ok",
            SurfaceStatus::Missing => "missing",
            SurfaceStatus::Blocked => "blocked",
            SurfaceStatus::Initialised => "initialised",
        }
    }

    pub fn parse(text: &str) -> Result<Self, String> {
        match text {
            "ok" => Ok(SurfaceStatus::Ok),
            "missing" => Ok(SurfaceStatus::Missing),
            "blocked" => Ok(SurfaceStatus::Blocked),
            "initialised" => Ok(SurfaceStatus::Initialised),
            other => Err(format!("unknown surface status {other:?}")),
        }
    }
}

/// One measured surface result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SurfaceResult {
    pub name: String,
    pub status: SurfaceStatus,
    pub detail: String,
}

/// One committed baseline row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockerRow {
    pub status: SurfaceStatus,
    pub note: String,
}

/// Full measured report for the upstream attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpstreamReport {
    pub surfaces: Vec<SurfaceResult>,
}

impl UpstreamReport {
    pub fn count(&self, status: SurfaceStatus) -> usize {
        self.surfaces.iter().filter(|s| s.status == status).count()
    }

    pub fn entry(&self) -> Option<&SurfaceResult> {
        self.surfaces.iter().find(|s| s.name == "suite-entry")
    }
}

struct Probe {
    path: &'static str,
    surfaces: &'static [&'static str],
    settle_ms: u64,
    canary: &'static str,
}

const PROBES: &[Probe] = &[
    Probe {
        path: "probes/surfaces.html",
        surfaces: &[
            "document-bindings",
            "dom-createElement",
            "dom-appendChild",
            "dom-insertBefore-removeChild",
            "dom-setAttribute",
            "dom-querySelector",
            "dom-querySelectorAll",
            "dom-innerHTML",
            "dom-textContent",
            "dom-body",
            "setTimeout",
            "setInterval",
            "fetch",
            "structuredClone",
            "navigator",
            "requestAnimationFrame",
            "performance",
            "performance-mark-startTime",
            "MessageChannel",
            "ResizeObserver",
            "localStorage",
            "URL",
            "URLSearchParams",
            "Event",
            "MouseEvent",
            "KeyboardEvent",
            "WheelEvent",
            "document-createEvent",
            "document-elementFromPoint",
            "document-baseURI",
            "window-innerWidth",
            "window-location",
            "window-history",
            "window-postMessage",
            "dom-iframe",
            "dom-shadowRoot",
            "dom-getBoundingClientRect",
            "dom-scrollIntoView",
            "dom-scroll-properties",
            "dom-value",
            "dom-focus",
            "dom-click",
            "dom-dispatchEvent",
            "dom-style",
            "dom-ownerDocument-defaultView",
            "dom-firstChild",
        ],
        settle_ms: 120,
        canary: "document-bindings",
    },
    Probe {
        path: "probes/async.html",
        surfaces: &[
            "async-probe-ran",
            "raf-callback",
            "setTimeout-across-frames",
            "message-channel-message",
        ],
        settle_ms: 1700,
        canary: "async-probe-ran",
    },
    Probe {
        path: "probes/iframe.html",
        surfaces: &[
            "iframe-probe-ran",
            "iframe-element",
            "iframe-contentDocument",
            "iframe-onload",
            "iframe-contentWindow-body",
        ],
        settle_ms: 700,
        canary: "iframe-probe-ran",
    },
    Probe {
        path: "probes/module-static.html",
        surfaces: &["module-static-probe-ran", "es-module-static"],
        settle_ms: 300,
        canary: "module-static-probe-ran",
    },
    Probe {
        path: "probes/module-dynamic.html",
        surfaces: &["module-dynamic-probe-ran", "es-module-dynamic-import"],
        settle_ms: 300,
        canary: "module-dynamic-probe-ran",
    },
    Probe {
        path: "probes/module-tla.html",
        surfaces: &["module-tla-probe-ran", "es-module-top-level-await"],
        settle_ms: 300,
        canary: "module-tla-probe-ran",
    },
];

/// Run every probe and the vendored upstream entry through the shell
/// path, returning the measured surface report.
pub fn run_upstream_check() -> Result<UpstreamReport, String> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    if !ensure_renderer_path_env() {
        return Err(
            "no built spiral-renderer found and auto-build failed; build it first with: \
             cargo build -p spiral-browser --bin spiral-renderer"
                .to_string(),
        );
    }
    let port = start_static_server(root)?;
    let mut surfaces = Vec::new();
    for probe in PROBES {
        surfaces.extend(run_probe_page(port, probe)?);
    }
    surfaces.push(run_upstream_entry(port)?);
    Ok(UpstreamReport { surfaces })
}

/// Format the measured report as the committed blockers baseline.
pub fn format_blockers(report: &UpstreamReport) -> String {
    let mut sorted: Vec<&SurfaceResult> = report.surfaces.iter().collect();
    sorted.sort_by(|a, b| a.name.cmp(&b.name));
    let mut out = String::from(BLOCKERS_HEADER);
    for surface in sorted {
        let note = sanitize_note(&surface.detail);
        out.push_str(&format!(
            "{}\t{}\t{}\n",
            surface.name,
            surface.status.as_str(),
            note
        ));
    }
    out
}

/// Write the measured report to `path` (sorted by surface name).
pub fn write_blockers(path: &Path, report: &UpstreamReport) -> Result<(), String> {
    std::fs::write(path, format_blockers(report))
        .map_err(|e| format!("writing blockers {}: {e}", path.display()))
}

/// Parse a blockers baseline text (`name<TAB>status<TAB>note`).
pub fn parse_blockers(text: &str) -> Result<BTreeMap<String, BlockerRow>, String> {
    let mut rows = BTreeMap::new();
    for (lineno, line) in text.lines().enumerate() {
        let line = line.trim_end_matches('\r');
        if line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        let fields: Vec<&str> = line.split('\t').collect();
        if fields.len() != 3 || fields[0].is_empty() || fields[1].is_empty() {
            return Err(format!("malformed blockers line {}: {line:?}", lineno + 1));
        }
        let name = fields[0].to_string();
        let status = SurfaceStatus::parse(fields[1])
            .map_err(|e| format!("blockers line {}: {e}", lineno + 1))?;
        let note = fields[2].to_string();
        if rows
            .insert(name.clone(), BlockerRow { status, note })
            .is_some()
        {
            return Err(format!(
                "duplicate blockers row for {name:?} (line {})",
                lineno + 1
            ));
        }
    }
    Ok(rows)
}

/// Load the committed blockers baseline.
pub fn load_blockers(path: &Path) -> Result<BTreeMap<String, BlockerRow>, String> {
    let text =
        std::fs::read_to_string(path).map_err(|e| format!("reading {}: {e}", path.display()))?;
    parse_blockers(&text)
}

/// Compare measured surfaces against the baseline. Empty only when
/// every measured surface matches its row and no baseline row is stale.
pub fn compare_blockers(
    report: &UpstreamReport,
    baseline: &BTreeMap<String, BlockerRow>,
) -> Vec<String> {
    let mut problems = Vec::new();
    let mut seen = HashSet::new();
    for surface in &report.surfaces {
        if !seen.insert(surface.name.as_str()) {
            problems.push(format!("{}: measured more than once", surface.name));
            continue;
        }
        match baseline.get(&surface.name) {
            Some(row) if row.status == surface.status => {}
            Some(row) => problems.push(format!(
                "{}: measured {} but baseline pins {} ({})",
                surface.name,
                surface.status.as_str(),
                row.status.as_str(),
                surface.detail
            )),
            None => problems.push(format!(
                "{}: new surface measured as {} ({}) has no blockers row",
                surface.name,
                surface.status.as_str(),
                surface.detail
            )),
        }
    }
    for (name, row) in baseline {
        if !seen.contains(name.as_str()) {
            problems.push(format!(
                "{name}: blockers row ({}) with no measured surface",
                row.status.as_str()
            ));
        }
    }
    if report
        .entry()
        .is_some_and(|e| e.status == SurfaceStatus::Initialised)
    {
        problems.push(
            "suite-entry: upstream entry initialised; run the vendored suite to completion and \
             publish a score instead of re-deferring"
                .to_string(),
        );
    }
    problems
}

fn sanitize_note(text: &str) -> String {
    text.replace(['\t', '\n', '\r'], " ").trim().to_string()
}

fn detail_for(status: SurfaceStatus, reported: bool) -> String {
    match status {
        SurfaceStatus::Ok => "measured present".to_string(),
        SurfaceStatus::Missing if reported => "probe reported missing".to_string(),
        SurfaceStatus::Missing => {
            "probe did not report (script or surface unavailable)".to_string()
        }
        SurfaceStatus::Blocked => "suite entry did not initialise".to_string(),
        SurfaceStatus::Initialised => "suite entry initialised".to_string(),
    }
}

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

fn navigate_on(app: &mut ShellApp, port: u16, path: &str, settle_ms: u64) -> Result<(), String> {
    let url = format!("http://127.0.0.1:{port}/{path}");
    app.navigate_to(&url)
        .map_err(|err| format!("navigate refused: {err}"))?;
    let deadline = Instant::now() + PROBE_TIMEOUT;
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
        return Err(format!("navigation error: {err}"));
    }
    if !presented {
        return Err("no frame presented within timeout".to_string());
    }
    let end = Instant::now() + Duration::from_millis(settle_ms.max(40));
    loop {
        app.pump_retained_loop();
        for _ in 0..5 {
            app.poll_renderer();
            if Instant::now() >= end {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        if Instant::now() >= end {
            break;
        }
    }
    Ok(())
}

fn marker_present(app: &mut ShellApp, query: &str) -> bool {
    let (_, total) = app.find_text(query);
    app.clear_find();
    total > 0
}

fn probe_surface(app: &mut ShellApp, name: &str) -> (SurfaceStatus, bool) {
    if marker_present(app, &format!("SURF:{name}=ok")) {
        return (SurfaceStatus::Ok, true);
    }
    if marker_present(app, &format!("SURF:{name}=missing")) {
        return (SurfaceStatus::Missing, true);
    }
    (SurfaceStatus::Missing, false)
}

fn run_probe_page(port: u16, probe: &Probe) -> Result<Vec<SurfaceResult>, String> {
    let mut app = make_app()?;
    navigate_on(&mut app, port, probe.path, probe.settle_ms)
        .map_err(|err| format!("{}: {err}", probe.path))?;
    let mut results = Vec::new();
    for &name in probe.surfaces {
        let (status, reported) = probe_surface(&mut app, name);
        if name == probe.canary && status != SurfaceStatus::Ok {
            return Err(format!(
                "{}: probe canary {name} did not report ok (probe script did not run)",
                probe.path
            ));
        }
        results.push(SurfaceResult {
            name: name.to_string(),
            status,
            detail: detail_for(status, reported),
        });
    }
    Ok(results)
}

fn run_upstream_entry(port: u16) -> Result<SurfaceResult, String> {
    let mut app = make_app()?;
    let path = "upstream/index.html?startAutomatically=false";
    match navigate_on(&mut app, port, path, 300) {
        Ok(()) => {
            let title = app.document_title().unwrap_or_default();
            let initialised = title.starts_with("Speedometer 3");
            let status = if initialised {
                SurfaceStatus::Initialised
            } else {
                SurfaceStatus::Blocked
            };
            let detail = if initialised {
                format!("upstream entry reached ready (title {title:?})")
            } else {
                format!("upstream entry did not initialise (title {title:?})")
            };
            Ok(SurfaceResult {
                name: "suite-entry".to_string(),
                status,
                detail,
            })
        }
        Err(err) => Ok(SurfaceResult {
            name: "suite-entry".to_string(),
            status: SurfaceStatus::Blocked,
            detail: format!("upstream entry navigation failed: {err}"),
        }),
    }
}

/// Loopback static server for the probe pages and vendored upstream entry.
fn start_static_server(root: &Path) -> Result<u16, String> {
    let listener = TcpListener::bind("127.0.0.1:0")
        .map_err(|e| format!("binding speedometer fixture server: {e}"))?;
    let port = listener
        .local_addr()
        .map_err(|e| format!("speedometer fixture server addr: {e}"))?
        .port();
    let root = root.to_path_buf();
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
            let path = raw_path.split('?').next().unwrap_or(raw_path);
            let (status, ctype, body) = serve_static(path, &root);
            let mut response = format!(
                "HTTP/1.1 {status}\r\ncontent-type: {ctype}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                body.len()
            )
            .into_bytes();
            response.extend_from_slice(&body);
            let _ = stream.write_all(&response);
        }
    });
    Ok(port)
}

fn serve_static(path: &str, root: &Path) -> (&'static str, &'static str, Vec<u8>) {
    if path.is_empty() || path.split('/').any(|part| part == "..") {
        return ("404 Not Found", "text/plain", b"not found".to_vec());
    }
    let file = root.join(path);
    match std::fs::read(&file) {
        Ok(bytes) => ("200 OK", ctype_for(&file), bytes),
        Err(_) => ("404 Not Found", "text/plain", b"not found".to_vec()),
    }
}

fn ctype_for(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_ascii_lowercase())
        .as_deref()
    {
        Some("html") | Some("htm") => "text/html",
        Some("mjs") | Some("js") => "text/javascript",
        Some("css") => "text/css",
        Some("json") => "application/json",
        Some("png") => "image/png",
        Some("svg") => "image/svg+xml",
        _ => "application/octet-stream",
    }
}

/// Point the shell's renderer locator at the workspace-built
/// `spiral-renderer` binary when the environment does not say where it
/// is (same standalone-crate problem as `tests/real-site-corpus`).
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
    eprintln!("speedometer: building spiral-renderer ({profile})…");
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

#[cfg(test)]
mod tests {
    use super::*;

    fn result(name: &str, status: SurfaceStatus) -> SurfaceResult {
        SurfaceResult {
            name: name.to_string(),
            status,
            detail: format!("detail for {name}"),
        }
    }

    #[test]
    fn surface_status_round_trips() {
        for status in [
            SurfaceStatus::Ok,
            SurfaceStatus::Missing,
            SurfaceStatus::Blocked,
            SurfaceStatus::Initialised,
        ] {
            assert_eq!(
                SurfaceStatus::parse(status.as_str()).expect("parse"),
                status
            );
        }
        assert!(SurfaceStatus::parse("maybe").is_err());
    }

    #[test]
    fn probe_surface_names_are_unique() {
        let mut seen = HashSet::new();
        for probe in PROBES {
            for name in probe.surfaces {
                assert!(seen.insert(*name), "duplicate probe surface {name}");
            }
            assert!(probe.surfaces.contains(&probe.canary));
        }
        assert!(seen.insert("suite-entry"));
    }

    #[test]
    fn blockers_text_round_trips_and_rejects_malformed_rows() {
        let report = UpstreamReport {
            surfaces: vec![
                result("requestAnimationFrame", SurfaceStatus::Missing),
                result("fetch", SurfaceStatus::Ok),
                result("suite-entry", SurfaceStatus::Blocked),
            ],
        };
        let text = format_blockers(&report);
        let rows = parse_blockers(&text).expect("parse formatted blockers");
        assert_eq!(rows.len(), 3);
        assert_eq!(rows["requestAnimationFrame"].status, SurfaceStatus::Missing);
        assert_eq!(rows["fetch"].status, SurfaceStatus::Ok);
        assert_eq!(rows["suite-entry"].status, SurfaceStatus::Blocked);
        assert!(parse_blockers("fetch\tok\n").is_err());
        assert!(parse_blockers("fetch\tbogus\tnote\n").is_err());
        assert!(parse_blockers("fetch\tok\ta\nfetch\tok\tb\n").is_err());
    }

    #[test]
    fn compare_blockers_flags_missing_drift_new_and_stale_rows() {
        let report = UpstreamReport {
            surfaces: vec![
                result("fetch", SurfaceStatus::Ok),
                result("requestAnimationFrame", SurfaceStatus::Missing),
            ],
        };
        let mut baseline = BTreeMap::new();
        baseline.insert(
            "fetch".to_string(),
            BlockerRow {
                status: SurfaceStatus::Ok,
                note: "present".to_string(),
            },
        );
        baseline.insert(
            "requestAnimationFrame".to_string(),
            BlockerRow {
                status: SurfaceStatus::Missing,
                note: "absent".to_string(),
            },
        );
        assert!(compare_blockers(&report, &baseline).is_empty());

        baseline.insert(
            "requestAnimationFrame".to_string(),
            BlockerRow {
                status: SurfaceStatus::Ok,
                note: "cleared".to_string(),
            },
        );
        let problems = compare_blockers(&report, &baseline);
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].contains("requestAnimationFrame"));

        let drifted = UpstreamReport {
            surfaces: vec![
                result("fetch", SurfaceStatus::Ok),
                result("requestAnimationFrame", SurfaceStatus::Missing),
                result("iframe-onload", SurfaceStatus::Missing),
            ],
        };
        baseline.insert(
            "requestAnimationFrame".to_string(),
            BlockerRow {
                status: SurfaceStatus::Missing,
                note: "absent".to_string(),
            },
        );
        baseline.insert(
            "stale-surface".to_string(),
            BlockerRow {
                status: SurfaceStatus::Missing,
                note: "gone".to_string(),
            },
        );
        let problems = compare_blockers(&drifted, &baseline);
        assert_eq!(problems.len(), 2, "{problems:?}");
        assert!(problems.iter().any(|p| p.contains("iframe-onload")));
        assert!(problems.iter().any(|p| p.contains("stale-surface")));

        let initialised = UpstreamReport {
            surfaces: vec![result("suite-entry", SurfaceStatus::Initialised)],
        };
        let mut baseline = BTreeMap::new();
        baseline.insert(
            "suite-entry".to_string(),
            BlockerRow {
                status: SurfaceStatus::Initialised,
                note: "ready".to_string(),
            },
        );
        let problems = compare_blockers(&initialised, &baseline);
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].contains("run the vendored suite"));
    }

    #[test]
    fn content_types_cover_the_vendored_entry() {
        assert_eq!(ctype_for(Path::new("index.html")), "text/html");
        assert_eq!(ctype_for(Path::new("main.mjs")), "text/javascript");
        assert_eq!(ctype_for(Path::new("main.css")), "text/css");
        assert_eq!(ctype_for(Path::new("config.json")), "application/json");
        assert_eq!(ctype_for(Path::new("logo.png")), "image/png");
        assert_eq!(ctype_for(Path::new("logo.svg")), "image/svg+xml");
        assert_eq!(ctype_for(Path::new("LICENSE")), "application/octet-stream");
    }

    #[test]
    fn static_server_refuses_parent_traversal() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let (status, _, _) = serve_static("../Cargo.toml", root);
        assert_eq!(status, "404 Not Found");
        let (status, ctype, _) = serve_static("probes/surfaces.html", root);
        assert_eq!(status, "200 OK");
        assert_eq!(ctype, "text/html");
    }
}
