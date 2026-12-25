//! Dev-only layout reftest harness (task M3-06).
//!
//! Each case under `cases/<name>/` is a WPT-style reftest pair:
//! `test.html` exercises one layout feature and `ref.html`
//! reaches the same visual result by plainer means. A case
//! passes when both documents rasterise to identical pixels
//! through `spiral_browser::slice::render_dom_frame_with_stylesheet`
//! over a DOM parsed here, with the document's `<style>`
//! blocks collected into the author stylesheet the same way
//! the renderer collects them (M3-50; collection added for
//! M3-13 so cascade cases can use `<style>`). This harness
//! therefore measures Gyre + paint + raster directly, NOT
//! the windowed binary path (no renderer process, no
//! network); the real-site corpus harness covers that path.
//! The software renderer is deterministic, so pixel equality
//! is stable run-to-run on the same build.
//!
//! Results are baseline-gated exactly like `parser-wpt`:
//! `baseline.tsv` records per-case pass/fail from the
//! measurement run that landed the harness, and the binary
//! exits non-zero when a case drops below its baseline row
//! or a case/baseline row appears or disappears. Regenerate
//! only when recording a new measured baseline, with the
//! change described in the task Result.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// One reftest case's result.
#[derive(Debug, Clone)]
pub struct CaseResult {
    pub case: String,
    pub passed: bool,
    /// Human-readable mismatch detail (empty when passed):
    /// differing-pixel count and bounding box.
    pub detail: String,
}

pub fn cases_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("cases")
}

/// Discover case directories (sorted) under `cases/`.
pub fn discover_cases(cases: &Path) -> Result<Vec<PathBuf>, String> {
    let mut dirs = Vec::new();
    let entries =
        std::fs::read_dir(cases).map_err(|e| format!("reading {}: {e}", cases.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("reading {}: {e}", cases.display()))?;
        let path = entry.path();
        if path.is_dir() && path.join("test.html").is_file() && path.join("ref.html").is_file() {
            dirs.push(path);
        }
    }
    dirs.sort();
    Ok(dirs)
}

/// Render one document to RGBA pixels via the slice pipeline.
fn render(html: &str) -> Result<(u32, u32, Vec<[u8; 4]>), String> {
    let dom = spiral_fmt::parse_html(html).map_err(|e| e.to_string())?;
    let sheet = page_stylesheet(&dom)?;
    let frame = spiral_browser::slice::render_dom_frame_with_stylesheet(&dom, &sheet)
        .map_err(|e| e.to_string())?;
    Ok((frame.width(), frame.height(), frame.pixels().to_vec()))
}

/// The author stylesheet for a case document: its `<style>`
/// blocks concatenated in document order (mirroring the
/// renderer's M3-50 collection; a `type` other than
/// `text/css` skips the block, and the `media` attribute is
/// not gated here — no case uses it, and `@media` rules
/// inside a block are evaluated by layout itself, M3-13).
fn page_stylesheet(dom: &spiral_dom::Dom) -> Result<spiral_fmt::Stylesheet, String> {
    let mut css = String::new();
    collect_style_text(dom, dom.root, &mut css);
    if css.trim().is_empty() {
        return Ok(spiral_fmt::Stylesheet::default());
    }
    spiral_fmt::parse_css(&css).map_err(|e| format!("parse <style> blocks: {e}"))
}

fn collect_style_text(dom: &spiral_dom::Dom, id: spiral_dom::NodeId, css: &mut String) {
    for child in dom.get_children(id).unwrap_or_default() {
        let tag = dom.get_tag(child).unwrap_or_default();
        if tag.eq_ignore_ascii_case("style") {
            let type_ok = dom
                .get_attribute(child, "type")
                .is_none_or(|t| t.trim().is_empty() || t.trim().eq_ignore_ascii_case("text/css"));
            if type_ok {
                collect_element_text(dom, child, css);
                css.push('\n');
            }
        }
        collect_style_text(dom, child, css);
    }
}

fn collect_element_text(dom: &spiral_dom::Dom, id: spiral_dom::NodeId, out: &mut String) {
    if dom.node_kind(id) == Some(spiral_dom::NodeKind::Text) {
        if let Some(text) = dom.get_text(id) {
            out.push_str(&text.content);
        }
        return;
    }
    for child in dom.get_children(id).unwrap_or_default() {
        collect_element_text(dom, child, out);
    }
}

/// Run one reftest pair; pass is exact pixel equality.
pub fn run_case(dir: &Path) -> CaseResult {
    let name = dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| dir.display().to_string());
    let fail = |detail: String| CaseResult {
        case: name.clone(),
        passed: false,
        detail,
    };
    let test_html = match std::fs::read_to_string(dir.join("test.html")) {
        Ok(html) => html,
        Err(e) => return fail(format!("read test.html: {e}")),
    };
    let ref_html = match std::fs::read_to_string(dir.join("ref.html")) {
        Ok(html) => html,
        Err(e) => return fail(format!("read ref.html: {e}")),
    };
    let (tw, th, tp) = match render(&test_html) {
        Ok(r) => r,
        Err(e) => return fail(format!("render test: {e}")),
    };
    let (rw, rh, rp) = match render(&ref_html) {
        Ok(r) => r,
        Err(e) => return fail(format!("render ref: {e}")),
    };
    if (tw, th) != (rw, rh) {
        return fail(format!("size mismatch test {tw}x{th} ref {rw}x{rh}"));
    }
    if tp == rp {
        return CaseResult {
            case: name,
            passed: true,
            detail: String::new(),
        };
    }
    let mut differing = 0usize;
    let (mut min_x, mut min_y) = (u32::MAX, u32::MAX);
    let (mut max_x, mut max_y) = (0u32, 0u32);
    for (i, (a, b)) in tp.iter().zip(rp.iter()).enumerate() {
        if a != b {
            differing += 1;
            let x = (i as u32) % tw;
            let y = (i as u32) / tw;
            min_x = min_x.min(x);
            min_y = min_y.min(y);
            max_x = max_x.max(x);
            max_y = max_y.max(y);
        }
    }
    if differing == 0 {
        return CaseResult {
            case: name,
            passed: true,
            detail: String::new(),
        };
    }
    fail(format!(
        "{differing} differing pixels, bbox x[{min_x}..={max_x}] y[{min_y}..={max_y}] ({}x{})",
        tw, th
    ))
}

/// Run every discovered case.
pub fn run_all(cases: &Path) -> Result<Vec<CaseResult>, String> {
    let dirs = discover_cases(cases)?;
    if dirs.is_empty() {
        return Err(format!("no reftest cases under {}", cases.display()));
    }
    Ok(dirs.iter().map(|d| run_case(d)).collect())
}

pub fn format_row(r: &CaseResult) -> String {
    let (passed, total) = if r.passed { (1, 1) } else { (0, 1) };
    format!(
        "{:<40} {:>4}/{:<4} {:5.1}%",
        r.case,
        passed,
        total,
        if r.passed { 100.0 } else { 0.0 }
    )
}

/// One baseline row: `case<TAB>passed<TAB>total`.
#[derive(Debug, Clone)]
pub struct BaselineRow {
    pub case: String,
    pub passed: usize,
    pub total: usize,
}

pub fn load_baseline(path: &Path) -> Result<Vec<BaselineRow>, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("reading baseline {}: {e}", path.display()))?;
    let mut rows = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut fields = line.split('\t');
        let case = fields
            .next()
            .ok_or_else(|| format!("malformed baseline line: {line:?}"))?
            .to_string();
        let passed: usize = fields
            .next()
            .and_then(|f| f.parse().ok())
            .ok_or_else(|| format!("malformed baseline line: {line:?}"))?;
        let total: usize = fields
            .next()
            .and_then(|f| f.parse().ok())
            .ok_or_else(|| format!("malformed baseline line: {line:?}"))?;
        rows.push(BaselineRow {
            case,
            passed,
            total,
        });
    }
    Ok(rows)
}

pub fn write_baseline(path: &Path, rows: &[CaseResult]) -> Result<(), String> {
    let mut sorted: Vec<&CaseResult> = rows.iter().collect();
    sorted.sort_by(|a, b| a.case.cmp(&b.case));
    let mut out = String::new();
    out.push_str(
        "# Committed spiral-gyre layout reftest baseline (task M3-06). Columns:\n\
         # case<TAB>passed<TAB>total. The harness exits non-zero when a case\n\
         # drops below its row or case set changes. Regenerate: --write-baseline\n",
    );
    for r in sorted {
        let (passed, total) = if r.passed { (1, 1) } else { (0, 1) };
        out.push_str(&format!("{}\t{}\t{}\n", r.case, passed, total));
    }
    std::fs::write(path, out).map_err(|e| format!("writing baseline {}: {e}", path.display()))
}

/// Compare results with the baseline: any case below its row,
/// any new case, or any vanished case is a problem.
pub fn regressions(results: &[CaseResult], baseline: &[BaselineRow]) -> Vec<String> {
    let mut messages = Vec::new();
    let by_name: BTreeMap<&str, &BaselineRow> =
        baseline.iter().map(|r| (r.case.as_str(), r)).collect();
    let mut seen = std::collections::HashSet::new();
    for result in results {
        seen.insert(result.case.as_str());
        match by_name.get(result.case.as_str()) {
            Some(row) => {
                let passed = if result.passed { 1 } else { 0 };
                if passed < row.passed {
                    messages.push(format!(
                        "{} regressed: {} passed, baseline {}",
                        result.case, passed, row.passed
                    ));
                }
            }
            None => messages.push(format!(
                "{} is not in baseline.tsv (regenerate with --write-baseline)",
                result.case
            )),
        }
    }
    for row in baseline {
        if !seen.contains(row.case.as_str()) {
            messages.push(format!("{} vanished from cases/", row.case));
        }
    }
    messages
}
