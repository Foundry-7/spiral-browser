//! Test262 smoke harness core (task M1-02).
//!
//! Dev-only runner crate: drives `spiral_vortex::vortex_eval` over a
//! vendored, curated subset of tc39/test262 (see
//! `fixtures/MANIFEST.txt` for provenance, quotas and licence) and
//! reports per-area pass rates against the committed baseline in
//! `tests/test262-smoke/baseline.tsv`.
//!
//! Each case runs in a child process of this harness binary under a
//! five-second timeout (`--one-case` mode): Vortex has no execution
//! limit, so a non-terminating loop (for example `while (true)`,
//! whose break handling is not wired up) or a stack-overflow abort
//! must become a recorded failure, not a hung or crashed harness.
//! The parent records timeouts and terminating signals as failures
//! with a reason.
//!
//! Grading is fail-closed. A positive test passes only when
//! `vortex_eval` completes successfully; a negative test passes
//! only when evaluation fails in the expected phase with the
//! expected error kind (see `check_case`). Anything the runner
//! cannot honour counts as a failure with a recorded reason and is
//! never silently skipped:
//!
//! - `async` tests: asynchronous completion via `$DONE` cannot be
//!   honoured by a one-shot evaluator, so they fail closed.
//! - `module` tests: Vortex executes scripts, not modules.
//! - `raw` tests: raw source handling is not implemented.
//! - `onlyStrict` tests: strict mode is not implemented.
//!   (`noStrict` tests run as-is; this runner executes the sloppy
//!   variant only and never runs a test twice.)
//! - Harness `includes:` other than `assert.js`, `sta.js` and
//!   `compareArray.js` (the surface `fixtures/harness/stub.js`
//!   provides): fail closed, naming the unsupported includes.
//! - Negative tests in the `resolution` phase, and runtime
//!   negatives expecting an error type Vortex cannot produce at
//!   runtime (for example `URIError` and `EvalError`, which have
//!   no variant, or `SyntaxError`, whose `VortexError::SyntaxError`
//!   variant is never constructed): fail closed.
//! - Runtime negatives whose source fails to lex or parse:
//!   lex/parse errors never satisfy a `runtime` expectation, even
//!   though they share the `SyntaxError` name; only genuine
//!   runtime VM errors of the expected type pass.
//!
//! Harness stubbing: positive tests that reference the harness
//! surface (`assert`, `$DONE`, `Test262Error`, `compareArray`, or a
//! non-empty `includes:` list) run with `fixtures/harness/stub.js`
//! prepended. The stub is valid JavaScript mirroring upstream
//! `harness/assert.js`/`sta.js`, but Vortex's parser rejects
//! function declarations and its interpreter rejects every call
//! except `console.log`, so stubbed tests fail today at the
//! prelude parse with the engine's own error recorded verbatim.
//! Negative tests always run bare, so their parse/runtime verdict
//! is the engine's own and can never be spoiled by the prelude.
//! Tests that reference no harness surface also run bare and can
//! genuinely pass today.
//!
//! Honesty notes: Vortex is a Phase-1 tree-walking interpreter
//! (object/member access, function calls, `for` headers and most
//! statements are unimplemented), so the measured baseline is
//! expected to be low. Those failures are the baseline's job to
//! record, not something this harness hides: every vendored case
//! is counted, passed or failed, and `baseline.tsv` pins the
//! measured rates. Compliance claims still need a harness number;
//! this crate is that harness for the smoke subset only.

use std::collections::BTreeMap;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use spiral_vortex::{vortex_eval, JsValue, VortexError};

/// Per-case child timeout. Vendored smoke files are small; anything
/// still running after this is a non-terminating loop or worse.
const CASE_TIMEOUT: Duration = Duration::from_secs(5);

/// Harness includes the stub prelude provides (see crate docs).
const PROVIDED_INCLUDES: [&str; 3] = ["assert.js", "sta.js", "compareArray.js"];

/// One row of the committed baseline: area name plus pass/total.
#[derive(Debug, Clone, PartialEq)]
pub struct BaselineRow {
    pub area: String,
    pub passed: usize,
    pub total: usize,
}

/// Aggregated result for a single area (first two path components).
#[derive(Debug, Clone, PartialEq)]
pub struct AreaResult {
    pub area: String,
    pub passed: usize,
    pub total: usize,
    pub failures: Vec<String>,
}

/// The frontmatter subset the grader acts on.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Frontmatter {
    pub features: Vec<String>,
    pub flags: Vec<String>,
    pub includes: Vec<String>,
    pub negative_phase: Option<String>,
    pub negative_type: Option<String>,
}

/// Load the committed baseline file (`area<TAB>passed<TAB>total` lines).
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
        let area = fields
            .next()
            .ok_or_else(|| format!("malformed baseline line: {line:?}"))?
            .to_string();
        let passed: usize = fields
            .next()
            .ok_or_else(|| format!("malformed baseline line: {line:?}"))?
            .parse()
            .map_err(|e| format!("baseline passed count in {line:?}: {e}"))?;
        let total: usize = fields
            .next()
            .ok_or_else(|| format!("malformed baseline line: {line:?}"))?
            .parse()
            .map_err(|e| format!("baseline total count in {line:?}: {e}"))?;
        if fields.next().is_some() {
            return Err(format!("malformed baseline line (extra field): {line:?}"));
        }
        rows.push(BaselineRow {
            area,
            passed,
            total,
        });
    }
    Ok(rows)
}

/// Write rows to the baseline path in sorted area order.
pub fn write_baseline(path: &Path, rows: &[AreaResult]) -> Result<(), String> {
    let mut sorted: Vec<&AreaResult> = rows.iter().collect();
    sorted.sort_by(|a, b| a.area.cmp(&b.area));
    let mut out = String::new();
    out.push_str(
        "# Committed spiral-vortex Test262 smoke baseline (M1-02; Tier A expansion\n\
         # M3-46: 180/376, original 326-case subset 164/326). Columns:\n\
         # area<TAB>passed<TAB>total. The harness exits non-zero when an area\n\
         # drops below its row here or its total changes. Regenerate: --write-baseline\n",
    );
    for r in sorted {
        out.push_str(&format!("{}\t{}\t{}\n", r.area, r.passed, r.total));
    }
    std::fs::write(path, out).map_err(|e| format!("writing baseline {}: {e}", path.display()))
}

/// Return the fixture root next to this crate (`tests/test262-smoke/fixtures`).
pub fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures")
}

/// Return the harness stub prelude (`fixtures/harness/stub.js`).
pub fn stub_path(fixtures: &Path) -> PathBuf {
    fixtures.join("harness").join("stub.js")
}

/// Area name for a fixture-relative path: the first two components
/// (`language/expressions`, `built-ins/Array`, ...), or the single
/// component for shallower paths.
pub fn area_of(rel: &Path) -> String {
    let mut parts = rel.components();
    let first = parts
        .next()
        .map(|c| c.as_os_str().to_string_lossy().into_owned());
    let second = parts
        .next()
        .map(|c| c.as_os_str().to_string_lossy().into_owned());
    match (first, second) {
        (Some(a), Some(b)) => format!("{a}/{b}"),
        (Some(a), None) => a,
        (None, _) => String::new(),
    }
}

/// Map an engine error to the Test262 expected-type vocabulary.
pub fn error_kind(err: &VortexError) -> &'static str {
    match err {
        VortexError::Lex { .. } | VortexError::Parse { .. } | VortexError::SyntaxError(_) => {
            "SyntaxError"
        }
        VortexError::TypeError(_) => "TypeError",
        VortexError::ReferenceError(_) => "ReferenceError",
        VortexError::RangeError(_) => "RangeError",
        VortexError::Throw(_) => "Throw",
        VortexError::Internal(_) | VortexError::AllocFailure | VortexError::Io(_) => "Internal",
    }
}

fn clean_item(raw: &str) -> String {
    let trimmed = raw.trim().trim_matches('\"').trim_matches('\'');
    trimmed.trim().to_string()
}

fn parse_inline_list(value: &str) -> Vec<String> {
    let inner = value.trim().trim_start_matches('[').trim_end_matches(']');
    inner
        .split(',')
        .map(clean_item)
        .filter(|s| !s.is_empty())
        .collect()
}

/// Parse the YAML frontmatter subset the grader acts on
/// (`features`, `flags`, `includes`, `negative.phase/type`).
/// Inline flow lists, block lists and multi-line flow lists are
/// supported; all other keys and block-scalar prose are ignored.
/// A source with no `/*--- ... ---*/` block yields the default
/// (positive, no flags/includes).
pub fn parse_frontmatter(source: &str) -> Frontmatter {
    let mut meta = Frontmatter::default();
    let Some(start) = source.find("/*---") else {
        return meta;
    };
    let rest = &source[start + 5..];
    let Some(end) = rest.find("---*/") else {
        return meta;
    };
    let block = &rest[..end];
    let lines: Vec<&str> = block.lines().collect();
    let mut current_list: Option<&'static str> = None;
    let mut in_negative = false;
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        i += 1;
        let trimmed = line.trim();
        if let Some(item_raw) = trimmed.strip_prefix("- ") {
            if let Some(key) = current_list {
                let item = clean_item(item_raw);
                if !item.is_empty() {
                    match key {
                        "features" => meta.features.push(item),
                        "flags" => meta.flags.push(item),
                        "includes" => meta.includes.push(item),
                        _ => {}
                    }
                }
            }
            continue;
        }
        let indented = line.starts_with([' ', '\t']);
        if indented && in_negative {
            if let Some(v) = trimmed.strip_prefix("phase:") {
                meta.negative_phase = Some(clean_item(v));
            } else if let Some(v) = trimmed.strip_prefix("type:") {
                meta.negative_type = Some(clean_item(v));
            }
            continue;
        }
        if indented {
            continue;
        }
        let Some((key, value_raw)) = line.split_once(':') else {
            continue;
        };
        let key = key.trim();
        let mut value = value_raw.trim().to_string();
        current_list = None;
        in_negative = false;
        match key {
            "features" | "flags" | "includes" => {
                // Multi-line flow list: keep consuming lines until ']'.
                while value.starts_with('[') && !value.contains(']') && i < lines.len() {
                    value = format!("{value} {}", lines[i].trim());
                    i += 1;
                }
                let items = parse_inline_list(&value);
                let target = match key {
                    "features" => &mut meta.features,
                    "flags" => &mut meta.flags,
                    _ => &mut meta.includes,
                };
                target.extend(items);
                if value.is_empty() {
                    current_list = Some(match key {
                        "features" => "features",
                        "flags" => "flags",
                        _ => "includes",
                    });
                }
            }
            "negative" => {
                in_negative = true;
            }
            _ => {}
        }
    }
    meta
}

/// Source with any frontmatter block removed (for harness-surface
/// detection; the block itself mentions `assert` in prose fields).
fn body_after_frontmatter(source: &str) -> &str {
    if let Some(start) = source.find("/*---") {
        if let Some(end) = source[start..].find("---*/") {
            return &source[start + end + 5..];
        }
    }
    source
}

fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "unknown panic payload".to_string()
    }
}

/// One guarded `vortex_eval` call: engine errors and panics both
/// become recorded failures instead of aborting the child.
fn eval_guarded(source: &str) -> Result<JsValue, Result<VortexError, String>> {
    let owned = source.to_string();
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| vortex_eval(&owned))) {
        Ok(result) => result.map_err(Ok),
        Err(payload) => Err(Err(format!(
            "engine panicked: {}",
            panic_message(payload.as_ref())
        ))),
    }
}

fn runtime_matches(expected: &str, kind: &str) -> bool {
    match expected {
        "TypeError" => kind == "TypeError",
        "ReferenceError" => kind == "ReferenceError",
        "RangeError" => kind == "RangeError",
        _ => false,
    }
}

/// Runtime expected types Vortex can genuinely produce today.
/// `SyntaxError` is excluded: `VortexError::SyntaxError` is never
/// constructed, so no runtime `SyntaxError` can occur (lex/parse
/// errors are not runtime errors; see `is_parse_phase_error`).
/// `EvalError` has no variant at all.
const SUPPORTED_RUNTIME_TYPES: [&str; 3] = ["TypeError", "ReferenceError", "RangeError"];

/// True for errors raised while lexing/parsing, before any runtime
/// execution. These must never satisfy a `runtime` negative
/// expectation, even though they share the `SyntaxError` name.
fn is_parse_phase_error(err: &VortexError) -> bool {
    matches!(err, VortexError::Lex { .. } | VortexError::Parse { .. })
}

const FLAG_LIMITS: [(&str, &str); 4] = [
    (
        "async",
        "unsupported flag async: async completion ($DONE) cannot be honoured by this runner",
    ),
    (
        "module",
        "unsupported flag module: module execution is not implemented",
    ),
    (
        "raw",
        "unsupported flag raw: raw source mode is not implemented",
    ),
    (
        "onlyStrict",
        "unsupported flag onlyStrict: strict mode is not implemented",
    ),
];

fn needs_stub(meta: &Frontmatter, body: &str) -> bool {
    !meta.includes.is_empty()
        || body.contains("assert(")
        || body.contains("assert.")
        || body.contains("$DONE")
        || body.contains("Test262Error")
        || body.contains("compareArray")
}

/// Grade one vendored case. `Ok(())` is a genuine pass; every other
/// outcome is a failure with a recorded reason (fail-closed: see
/// the crate docs for the unsupported-feature list).
fn check_case(source: &str, stub: &str) -> Result<(), String> {
    let meta = parse_frontmatter(source);
    for (flag, reason) in FLAG_LIMITS {
        if meta.flags.iter().any(|f| f == flag) {
            return Err(reason.to_string());
        }
    }
    let unknown_includes: Vec<&str> = meta
        .includes
        .iter()
        .map(String::as_str)
        .filter(|inc| !PROVIDED_INCLUDES.contains(inc))
        .collect();
    if !unknown_includes.is_empty() {
        return Err(format!(
            "unsupported harness include(s): {} (stub provides assert.js, sta.js, compareArray.js)",
            unknown_includes.join(", ")
        ));
    }

    if let Some(phase) = &meta.negative_phase {
        return check_negative(source, &meta, phase);
    }

    let body = body_after_frontmatter(source);
    let run_source = if needs_stub(&meta, body) {
        format!("{stub}\n{source}")
    } else {
        source.to_string()
    };
    match eval_guarded(&run_source) {
        Ok(_) => Ok(()),
        Err(Ok(err)) => Err(err.to_string()),
        Err(Err(reason)) => Err(reason),
    }
}

fn check_negative(source: &str, meta: &Frontmatter, phase: &str) -> Result<(), String> {
    match phase {
        "parse" => match eval_guarded(source) {
            Ok(value) => Err(format!(
                "expected parse SyntaxError, evaluation completed with {value}"
            )),
            Err(Ok(err)) if error_kind(&err) == "SyntaxError" => Ok(()),
            Err(Ok(err)) => Err(format!(
                "expected parse SyntaxError, got {}: {err}",
                error_kind(&err)
            )),
            Err(Err(reason)) => Err(reason),
        },
        "runtime" => {
            let expected = meta
                .negative_type
                .as_deref()
                .ok_or_else(|| "negative runtime test without expected type".to_string())?;
            if !SUPPORTED_RUNTIME_TYPES.contains(&expected) {
                if expected == "SyntaxError" {
                    return Err(
                        "unsupported expected error type SyntaxError: Vortex never constructs \
                         a runtime SyntaxError (VortexError::SyntaxError is unused), so a \
                         runtime SyntaxError expectation cannot be honoured"
                            .to_string(),
                    );
                }
                return Err(format!(
                    "unsupported expected error type {expected}: Vortex has no matching runtime error variant"
                ));
            }
            match eval_guarded(source) {
                Ok(value) => Err(format!(
                    "expected runtime {expected}, evaluation completed with {value}"
                )),
                Err(Ok(err)) if is_parse_phase_error(&err) => Err(format!(
                    "expected runtime {expected}, got parse-phase error {}: {err}",
                    error_kind(&err)
                )),
                Err(Ok(err)) if runtime_matches(expected, error_kind(&err)) => Ok(()),
                Err(Ok(err)) => Err(format!(
                    "expected runtime {expected}, got {}: {err}",
                    error_kind(&err)
                )),
                Err(Err(reason)) => Err(reason),
            }
        }
        other => Err(format!(
            "unsupported negative phase {other:?}: only parse and runtime phases are graded"
        )),
    }
}

/// Run one fixture file in-process and print its protocol line
/// (`RESULT\tpass` or `RESULT\tfail\t<one-line reason>`).
/// Used by the `--one-case` child mode.
pub fn run_one_file(path: &Path) -> Result<(), String> {
    let source =
        std::fs::read_to_string(path).map_err(|e| format!("reading {}: {e}", path.display()))?;
    let fixtures = fixtures_dir();
    let stub = std::fs::read_to_string(stub_path(&fixtures))
        .map_err(|e| format!("reading harness stub: {e}"))?;
    match check_case(&source, &stub) {
        Ok(()) => println!("RESULT\tpass"),
        Err(reason) => {
            let one_line = reason.replace(['\t', '\n', '\r'], " ");
            let trimmed: String = one_line.chars().take(400).collect();
            println!("RESULT\tfail\t{trimmed}");
        }
    }
    Ok(())
}

/// Name a Unix signal number for failure messages.
#[cfg(unix)]
fn signal_name(code: i32) -> String {
    match code {
        6 => "SIGABRT (stack overflow abort)".to_string(),
        11 => "SIGSEGV".to_string(),
        9 => "SIGKILL".to_string(),
        _ => format!("signal {code}"),
    }
}

/// Locate the `test262-smoke` binary for subprocess supervision.
/// Resolution order: `TEST262_SMOKE_BIN`, then the binary in the
/// current executable's directory, then each ancestor up to five
/// levels (covers `target/debug/test262-smoke` from test binaries
/// under `target/debug/deps/`).
pub fn harness_binary() -> Option<PathBuf> {
    if let Ok(v) = std::env::var("TEST262_SMOKE_BIN") {
        if !v.is_empty() {
            return Some(PathBuf::from(v));
        }
    }
    let exe = std::env::current_exe().ok()?;
    let mut dir = exe.parent()?.to_path_buf();
    for _ in 0..5 {
        // Windows binaries carry `.exe`; accept either spelling
        // on every platform so the search stays portable.
        for name in ["test262-smoke.exe", "test262-smoke"] {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
        match dir.parent() {
            Some(parent) => dir = parent.to_path_buf(),
            None => break,
        }
    }
    None
}

fn run_case_supervised(path: &Path, exe: Option<&Path>) -> Result<(), String> {
    let Some(exe) = exe else {
        return Err("harness binary not found (set TEST262_SMOKE_BIN); case not run".to_string());
    };
    let mut child = Command::new(exe)
        .args(["--one-case", &path.to_string_lossy()])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("could not spawn harness child: {e}"))?;
    let deadline = Instant::now() + CASE_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(_status)) => break,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!(
                        "timeout after {}s (possible non-terminating loop)",
                        CASE_TIMEOUT.as_secs()
                    ));
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(e) => return Err(format!("waiting for harness child: {e}")),
        }
    }
    let status = child
        .wait()
        .map_err(|e| format!("waiting for harness child: {e}"))?;
    let mut stdout = String::new();
    if let Some(mut pipe) = child.stdout.take() {
        let _ = pipe.read_to_string(&mut stdout);
    }
    for line in stdout.lines() {
        let mut fields = line.splitn(3, '\t');
        match (fields.next(), fields.next(), fields.next()) {
            (Some("RESULT"), Some("pass"), _) => return Ok(()),
            (Some("RESULT"), Some("fail"), Some(reason)) => {
                return Err(reason.to_string());
            }
            _ => {}
        }
    }
    match status.code() {
        Some(code) => Err(format!("harness child exited {code} without a result")),
        None => {
            #[cfg(unix)]
            {
                use std::os::unix::process::ExitStatusExt;
                match status.signal() {
                    Some(sig) => Err(format!("harness child crashed ({})", signal_name(sig))),
                    None => Err("harness child terminated without a result".to_string()),
                }
            }
            #[cfg(not(unix))]
            {
                Err("harness child terminated without a result".to_string())
            }
        }
    }
}

fn collect_cases(fixtures: &Path) -> Result<Vec<PathBuf>, String> {
    let mut files = Vec::new();
    for area_root in ["language", "built-ins"] {
        let root = fixtures.join(area_root);
        let mut stack = vec![root];
        while let Some(dir) = stack.pop() {
            let rd =
                std::fs::read_dir(&dir).map_err(|e| format!("reading {}: {e}", dir.display()))?;
            for entry in rd {
                let entry = entry.map_err(|e| format!("{e}"))?;
                let p = entry.path();
                if p.is_dir() {
                    stack.push(p);
                } else if p.extension().map(|x| x == "js").unwrap_or(false) {
                    files.push(p);
                }
            }
        }
    }
    files.sort();
    Ok(files)
}

/// Run every vendored case under `fixtures/` (the `language/` and
/// `built-ins/` trees) and return per-area results.
pub fn run_all(fixtures: &Path) -> Result<Vec<AreaResult>, String> {
    let exe = harness_binary();
    let mut by_area: BTreeMap<String, AreaResult> = BTreeMap::new();
    for path in collect_cases(fixtures)? {
        let rel = path
            .strip_prefix(fixtures)
            .map_err(|e| format!("{} not under fixtures: {e}", path.display()))?
            .to_path_buf();
        let area = area_of(&rel);
        let entry = by_area.entry(area.clone()).or_insert_with(|| AreaResult {
            area: area.clone(),
            passed: 0,
            total: 0,
            failures: Vec::new(),
        });
        entry.total += 1;
        match run_case_supervised(&path, exe.as_deref()) {
            Ok(()) => entry.passed += 1,
            Err(reason) => entry.failures.push(format!("{}: {reason}", rel.display())),
        }
    }
    Ok(by_area.into_values().collect())
}

/// Format a one-line summary row for the terminal/report.
pub fn format_row(r: &AreaResult) -> String {
    let pct = if r.total == 0 {
        0.0
    } else {
        r.passed as f64 * 100.0 / r.total as f64
    };
    format!("{:<40} {:>4}/{:<4} {:5.1}%", r.area, r.passed, r.total, pct)
}

/// Compare results with the baseline. Returns regression messages
/// (empty only when every area matches its baseline row: same
/// total, passes at or above the baseline). A total that differs
/// in either direction is a regression, so deleting failing
/// fixtures cannot pass the gate silently.
pub fn regressions(results: &[AreaResult], baseline: &[BaselineRow]) -> Vec<String> {
    let mut messages = Vec::new();
    let by_name: BTreeMap<&str, &BaselineRow> =
        baseline.iter().map(|r| (r.area.as_str(), r)).collect();
    for result in results {
        match by_name.get(result.area.as_str()) {
            Some(row) => {
                if result.total != row.total {
                    messages.push(format!(
                        "{}: total {} differs from baseline total {} (baseline out of date — refresh with --write-baseline)",
                        result.area, result.total, row.total
                    ));
                }
                if result.passed < row.passed {
                    messages.push(format!(
                        "{}: {} passed, baseline {} (regression)",
                        result.area, result.passed, row.passed
                    ));
                }
            }
            None => {
                messages.push(format!("{}: no baseline row (new area)", result.area));
            }
        }
    }
    let known: Vec<&str> = results.iter().map(|r| r.area.as_str()).collect();
    for row in baseline {
        if !known.contains(&row.area.as_str()) {
            messages.push(format!("{}: baseline row with no current area", row.area));
        }
    }
    messages
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frontmatter_parses_inline_and_block_lists() {
        let src = "/*---\ndescription: demo\nfeatures: [let, Symbol]\nflags: [onlyStrict]\nincludes: [assert.js, sta.js]\nnegative:\n  phase: parse\n  type: SyntaxError\n---*/\nvar x = 1;\n";
        let m = parse_frontmatter(src);
        assert_eq!(m.features, vec!["let".to_string(), "Symbol".to_string()]);
        assert_eq!(m.flags, vec!["onlyStrict".to_string()]);
        assert_eq!(
            m.includes,
            vec!["assert.js".to_string(), "sta.js".to_string()]
        );
        assert_eq!(m.negative_phase.as_deref(), Some("parse"));
        assert_eq!(m.negative_type.as_deref(), Some("SyntaxError"));
    }

    #[test]
    fn frontmatter_parses_block_lists() {
        let src = "/*---\ndescription: demo\nincludes:\n  - compareArray.js\nflags:\n  - noStrict\n---*/\n1;\n";
        let m = parse_frontmatter(src);
        assert_eq!(m.includes, vec!["compareArray.js".to_string()]);
        assert_eq!(m.flags, vec!["noStrict".to_string()]);
        assert_eq!(m.negative_phase, None);
    }

    #[test]
    fn frontmatter_defaults_without_block() {
        let m = parse_frontmatter("1 + 2;\n");
        assert_eq!(m, Frontmatter::default());
    }

    #[test]
    fn error_kind_maps_vocabulary() {
        assert_eq!(
            error_kind(&VortexError::Parse {
                message: "x".into(),
                line: 1,
                col: 1
            }),
            "SyntaxError"
        );
        assert_eq!(error_kind(&VortexError::TypeError("x".into())), "TypeError");
        assert_eq!(
            error_kind(&VortexError::ReferenceError("x".into())),
            "ReferenceError"
        );
        assert_eq!(
            error_kind(&VortexError::RangeError("x".into())),
            "RangeError"
        );
        assert_eq!(error_kind(&VortexError::Throw("x".into())), "Throw");
        assert_eq!(error_kind(&VortexError::Internal("x".into())), "Internal");
        assert_eq!(error_kind(&VortexError::AllocFailure), "Internal");
    }

    #[test]
    fn area_of_uses_first_two_components() {
        assert_eq!(
            area_of(Path::new("language/expressions/addition/x.js")),
            "language/expressions"
        );
        assert_eq!(
            area_of(Path::new("built-ins/Array/prototype/y.js")),
            "built-ins/Array"
        );
        assert_eq!(area_of(Path::new("language/x.js")), "language/x.js");
    }

    #[test]
    fn regressions_flags_total_only_change() {
        let baseline = vec![BaselineRow {
            area: "language/expressions".to_string(),
            passed: 3,
            total: 10,
        }];
        let shrunk = AreaResult {
            area: "language/expressions".to_string(),
            passed: 3,
            total: 9,
            failures: Vec::new(),
        };
        let problems = regressions(&[shrunk], &baseline);
        assert_eq!(problems.len(), 1, "problems: {problems:?}");
        assert!(problems[0].contains("total"), "problems: {problems:?}");

        let grown = AreaResult {
            area: "language/expressions".to_string(),
            passed: 3,
            total: 11,
            failures: Vec::new(),
        };
        let problems = regressions(&[grown], &baseline);
        assert_eq!(problems.len(), 1, "problems: {problems:?}");
        assert!(problems[0].contains("total"), "problems: {problems:?}");
    }

    #[test]
    fn regressions_clean_when_matching_and_flags_pass_drop() {
        let baseline = vec![BaselineRow {
            area: "language/expressions".to_string(),
            passed: 3,
            total: 10,
        }];
        let matching = AreaResult {
            area: "language/expressions".to_string(),
            passed: 3,
            total: 10,
            failures: Vec::new(),
        };
        assert!(
            regressions(&[matching], &baseline).is_empty(),
            "matching result must be clean"
        );

        let dropped = AreaResult {
            area: "language/expressions".to_string(),
            passed: 2,
            total: 10,
            failures: Vec::new(),
        };
        let problems = regressions(&[dropped], &baseline);
        assert_eq!(problems.len(), 1, "problems: {problems:?}");
        assert!(problems[0].contains("regression"), "problems: {problems:?}");
    }

    #[test]
    fn check_case_passes_bare_positive_and_fails_closed_on_async() {
        let stub = "function assert(c) { if (!c) { throw 1; } }\n";
        check_case("1 + 2;\n", stub).expect("bare arithmetic must pass");
        let async_src = "/*---\ndescription: demo\nflags: [async]\n---*/\nassert(true);\n";
        let err = check_case(async_src, stub).expect_err("async must fail closed");
        assert!(err.contains("async"), "unexpected reason: {err}");
    }

    #[test]
    fn check_case_negative_parse_is_genuine() {
        let stub = "";
        let bad = "/*---\ndescription: demo\nnegative:\n  phase: parse\n  type: SyntaxError\n---*/\nvar = 5;\n";
        check_case(bad, stub).expect("genuine parse failure must pass");
        let good = "/*---\ndescription: demo\nnegative:\n  phase: parse\n  type: SyntaxError\n---*/\n1 + 2;\n";
        let err = check_case(good, stub).expect_err("valid syntax must fail the negative");
        assert!(
            err.contains("expected parse SyntaxError"),
            "unexpected reason: {err}"
        );
    }

    #[test]
    fn check_case_negative_runtime_fails_on_parse_error() {
        // decl-lex-restricted-global shape: a runtime SyntaxError
        // expectation whose body `let undefined;` is rejected at
        // parse time today. Vortex never constructs a runtime
        // SyntaxError, so this must fail closed as unsupported
        // rather than pass on the parse error.
        let decl_lex = "/*---\ndescription: demo\nnegative:\n  phase: runtime\n  type: SyntaxError\n---*/\nlet undefined;\n";
        let err =
            check_case(decl_lex, "").expect_err("runtime SyntaxError expectation must fail closed");
        assert!(err.contains("unsupported"), "unexpected reason: {err}");
        assert!(err.contains("SyntaxError"), "unexpected reason: {err}");

        // A parse error must not satisfy any runtime expectation,
        // even a supported one.
        let parse_as_runtime = "/*---\ndescription: demo\nnegative:\n  phase: runtime\n  type: ReferenceError\n---*/\nvar = 5;\n";
        let err = check_case(parse_as_runtime, "")
            .expect_err("parse error must not pass a runtime negative");
        assert!(err.contains("parse-phase"), "unexpected reason: {err}");

        // EvalError has no variant; it must not pass on an
        // unrelated SyntaxError.
        let eval_src = "/*---\ndescription: demo\nnegative:\n  phase: runtime\n  type: EvalError\n---*/\nvar = 5;\n";
        let err = check_case(eval_src, "").expect_err("EvalError expectation must fail closed");
        assert!(err.contains("unsupported"), "unexpected reason: {err}");
    }

    #[test]
    fn check_case_negative_runtime_genuine_error_passes() {
        // An undeclared identifier parses, then fails at runtime
        // with ReferenceError from the interpreter.
        let src = "/*---\ndescription: demo\nnegative:\n  phase: runtime\n  type: ReferenceError\n---*/\nmissingName;\n";
        check_case(src, "").expect("genuine runtime ReferenceError must pass");

        // The same runtime error under the wrong expected type
        // must fail.
        let wrong = "/*---\ndescription: demo\nnegative:\n  phase: runtime\n  type: TypeError\n---*/\nmissingName;\n";
        let err = check_case(wrong, "").expect_err("mismatched runtime type must fail");
        assert!(
            err.contains("expected runtime TypeError"),
            "unexpected reason: {err}"
        );
    }

    #[test]
    fn check_case_unknown_include_fails_closed() {
        let src = "/*---\ndescription: demo\nincludes: [propertyHelper.js]\n---*/\n1;\n";
        let err = check_case(src, "").expect_err("unknown include must fail closed");
        assert!(
            err.contains("unsupported harness include"),
            "unexpected reason: {err}"
        );
    }
}
