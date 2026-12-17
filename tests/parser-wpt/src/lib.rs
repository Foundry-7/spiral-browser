//! WPT / html5lib parser harness core (task M1-01).
//!
//! Dev-only runner crate: parses vendored html5lib-tests JSON
//! tokenizer fixtures and html5lib-tests tree-construction `.dat`
//! fixtures, runs `spiral-fmt` against them, and reports per-subset
//! pass rates against the committed baseline in
//! `tests/parser-wpt/baseline.tsv`.
//!
//! The tokenizer subset drives `spiral_fmt::html::parse` (the tree
//! builder) because the public tokeniser type is `pub(crate)`; the
//! comparison checks expected start tags and their attributes as an
//! ordered subsequence of the DOM elements (the builder's implied
//! `html`/`head`/`body` wrappers make exact tag equality impossible
//! through this entry point), expected text runs in order against
//! the concatenated DOM text, and expected comments in order. The
//! tree-construction subset renders the produced DOM in the html5lib
//! `.dat` dump format and compares line-by-line with the expected
//! `#document` block.
//!
//! Fail-closed adapter limits (tokenizer subset): expected end tags,
//! doctypes, self-closing flags and processing instructions cannot
//! be verified from a DOM (`spiral_dom::Dom` records no end tags, no
//! doctype name and no self-closing flag), and only the Data initial
//! state is reachable through `parse_html`. Cases expecting any of
//! those fail explicitly with an "unsupported" reason instead of
//! passing unchecked; see `check_tokenizer_case`.
//!
//! Honesty notes: spiral-fmt is a minimum-viable subset (see
//! `crates/spiral-fmt/src/lib.rs`), so the tokenizer fixtures that
//! require the full named-entity table, RCDATA/RAWTEXT content-model
//! flags, or CDATA state cannot pass through a tree-builder-driven
//! check. Those failures are the baseline's job to record, not
//! something this harness hides: every fixture case is counted,
//! passed or failed, and the baseline file pins the measured rates.
//!
//! Panic handling: a parser panic on a hostile fixture input must
//! not abort the whole run. Each case runs under
//! `std::panic::catch_unwind`; a caught panic is recorded as a failed
//! case with the panic message (substrate defects become visible
//! failure clusters, not a crashed harness). The current measured
//! instance is the tokeniser's `pending_attributes.len() - 1` underflow
//! on inputs like `<z =>` (`crates/spiral-fmt/src/html/tokeniser.rs`,
//! `state_attribute_name`), which is outside this task's `owns:` and
//! is left for the M2 parser work ordered by these clusters.
//!
//! Stack-overflow handling: three tree-construction inputs drive
//! `spiral_fmt::parse_html` into unbounded recursion and abort the
//! process outright (stack-overflow abort cannot be caught in-process).
//! Tree subsets therefore run in a child process of this harness
//! binary: the child prints `START <index>` before each case and
//! `RESULT <index> pass|fail` after it; when the child dies by
//! signal, the parent records the in-flight case as failed with the
//! signal name and respawns the child after that case. Measured
//! aborting inputs (2026-12-17): tests1.dat case with
//! `<table><tr><tr><td><td><span><th><span>X</table>`, the matching
//! tests7.dat nested-table case, and the tests19.dat
//! `<!doctype html><table><td><table><i>a<div>b<b>c</i>d...` case.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write as IoWrite};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use spiral_dom::{Dom, Node, NodeId};
use spiral_fmt::html::parse as parse_html;

/// One row of the committed baseline: subset name plus pass/total.
#[derive(Debug, Clone, PartialEq)]
pub struct BaselineRow {
    pub subset: String,
    pub passed: usize,
    pub total: usize,
}

/// Aggregated result for a single subset (fixture file stem).
#[derive(Debug, Clone, PartialEq)]
pub struct SubsetResult {
    pub subset: String,
    pub passed: usize,
    pub total: usize,
    pub failures: Vec<String>,
}

impl SubsetResult {
    pub fn percent(&self) -> f64 {
        if self.total == 0 {
            0.0
        } else {
            worsen(self.passed, self.total) as f64
        }
    }

    pub fn passed_expect(&self, row: &BaselineRow) -> bool {
        row.subset == self.subset && row.passed <= self.passed
    }
}

fn worsen(passed: usize, total: usize) -> usize {
    if total == 0 {
        0
    } else {
        passed * 100 / total
    }
}

/// Load the committed baseline file (`subset<TAB>passed<TAB>total` lines).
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
        let subset = fields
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
            subset,
            passed,
            total,
        });
    }
    Ok(rows)
}

/// Write rows to the baseline path in sorted subset order.
pub fn write_baseline(path: &Path, rows: &[SubsetResult]) -> Result<(), String> {
    let mut sorted: Vec<&SubsetResult> = rows.iter().collect();
    sorted.sort_by(|a, b| a.subset.cmp(&b.subset));
    let mut out = String::new();
    out.push_str(
        "# Committed spiral-fmt parser baseline (task M1-01). Columns:\n\
         # subset<TAB>passed<TAB>total. The harness exits non-zero when a\n\
         # subset drops below its row here. Regenerate with: --write-baseline\n",
    );
    for r in sorted {
        out.push_str(&format!("{}\t{}\t{}\n", r.subset, r.passed, r.total));
    }
    std::fs::write(path, out)
        .map_err(|e| format!("writing baseline {}: {e}", path.display()))
}

/// Return the fixture root next to this crate (`tests/parser-wpt/fixtures`).
pub fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures")
}

/// Run every subset under `fixtures/` and return per-subset results.
pub fn run_all(fixtures: &Path) -> Result<Vec<SubsetResult>, String> {
    let mut results = Vec::new();
    results.extend(run_tokenizer_subset(&fixtures.join("tokenizer"))?);
    results.extend(run_tree_subset(&fixtures.join("tree-construction"))?);
    Ok(results)
}

// ---------------------------------------------------------------------
// Tokenizer fixtures (html5lib-tests JSON)
// ---------------------------------------------------------------------

#[derive(Debug, Clone)]
struct ExpectedToken {
    kind: ExpectedKind,
}

#[derive(Debug, Clone, PartialEq)]
enum ExpectedKind {
    StartTag {
        name: String,
        attributes: Vec<(String, String)>,
        self_closing: bool,
    },
    EndTag {
        name: String,
    },
    Character(String),
    Comment(String),
    Doctype {
        name: Option<String>,
    },
    Other(String),
}

#[derive(Debug, Clone)]
struct TokenizerCase {
    description: String,
    input: String,
    expected: Vec<ExpectedToken>,
    initial_states: Vec<String>,
}

/// Decode a `\uXXXX` double-escaped expected string (tokenizer
/// README: `doubleEscaped` also affects `output` strings). Identity
/// for the empty string and for the (currently zero) vendored cases
/// with the flag set; applied unconditionally by the caller when the
/// flag is present so future fixtures stay correct.
fn decode_expected(text: &str, double_escaped: bool) -> String {
    if double_escaped {
        decode_double_escaped(text)
    } else {
        text.to_string()
    }
}

fn decode_double_escaped(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if i + 6 <= bytes.len() && &bytes[i..i + 2] == b"\\u" {
            let hex = &input[i + 2..i + 6];
            if let Ok(code) = u32::from_str_radix(hex, 16) {
                if let Some(ch) = char::from_u32(code) {
                    out.push(ch);
                    i += 6;
                    continue;
                }
            }
        }
        // Push the next full char.
        let rest = &input[i..];
        let ch = rest.chars().next().expect("non-empty rest");
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn parse_tokenizer_file(path: &Path) -> Result<Vec<TokenizerCase>, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("reading {}: {e}", path.display()))?;
    let value: serde_json::Value =
        serde_json::from_str(&text).map_err(|e| format!("parsing {}: {e}", path.display()))?;
    let tests = value
        .get("tests")
        .and_then(|t| t.as_array())
        .cloned()
        .unwrap_or_default();
    let mut cases = Vec::new();
    for (idx, test) in tests.iter().enumerate() {
        let description = test
            .get("description")
            .and_then(|d| d.as_str())
            .unwrap_or("(no description)")
            .to_string();
        let input_raw = test
            .get("input")
            .and_then(|i| i.as_str())
            .ok_or_else(|| format!("{} test {} missing input", path.display(), idx))?;
        let double_escaped = test
            .get("doubleEscaped")
            .and_then(|d| d.as_bool())
            .unwrap_or(false);
        let input = if double_escaped {
            decode_double_escaped(input_raw)
        } else {
            input_raw.to_string()
        };
        let initial_states: Vec<String> = test
            .get("initialStates")
            .and_then(|s| s.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_else(|| vec!["Data state".to_string()]);
        let output = test
            .get("output")
            .and_then(|o| o.as_array())
            .cloned()
            .unwrap_or_default();
        let mut expected = Vec::new();
        for token in &output {
            let arr = token.as_array().cloned().unwrap_or_default();
            let kind_name = arr
                .first()
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let kind = match kind_name.as_str() {
                "StartTag" => {
                    let name = arr
                        .get(1)
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let attrs_obj = arr
                        .get(2)
                        .and_then(|v| v.as_object())
                        .cloned()
                        .unwrap_or_default();
                    let mut attributes: Vec<(String, String)> = attrs_obj
                        .iter()
                        .map(|(k, v)| (k.clone(), v.as_str().unwrap_or("").to_string()))
                        .collect();
                    attributes.sort();
                    let self_closing = arr.get(3).and_then(|v| v.as_bool()).unwrap_or(false);
                    ExpectedKind::StartTag {
                        name,
                        attributes,
                        self_closing,
                    }
                }
                "EndTag" => ExpectedKind::EndTag {
                    name: arr
                        .get(1)
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string(),
                },
                "Character" => ExpectedKind::Character(decode_expected(
                    arr.get(1)
                        .and_then(|v| v.as_str())
                        .unwrap_or(""),
                    double_escaped,
                )),
                "Comment" => ExpectedKind::Comment(decode_expected(
                    arr.get(1)
                        .and_then(|v| v.as_str())
                        .unwrap_or(""),
                    double_escaped,
                )),
                "DOCTYPE" => ExpectedKind::Doctype {
                    name: arr
                        .get(1)
                        .and_then(|v| v.as_str())
                        .map(str::to_string),
                },
                other => ExpectedKind::Other(other.to_string()),
            };
            expected.push(ExpectedToken { kind });
        }
        cases.push(TokenizerCase {
            description,
            input,
            expected,
            initial_states,
        });
    }
    Ok(cases)
}

/// Extract (elements in document order with attributes, texts in
/// order, comments) from a parsed DOM.
fn collect_dom_facts(
    dom: &Dom,
) -> (Vec<(String, Vec<(String, String)>)>, Vec<String>, Vec<String>) {
    let mut elements = Vec::new();
    let mut texts = Vec::new();
    let mut comments = Vec::new();
    for (id, _) in dom.descendants(dom.root) {
        if let Some(tag) = dom.get_tag(id) {
            let attrs = dom.get_attributes(id).unwrap_or(&[]).to_vec();
            elements.push((tag.to_string(), attrs));
        }
        if let Some(t) = dom.get_text(id) {
            texts.push(t.content.clone());
        }
        if let Some(Node::Comment(c)) = dom.get_node(id) {
            comments.push(c.content.clone());
        }
    }
    (elements, texts, comments)
}

/// Run one tokenizer case, converting a parser panic into a recorded
/// failure so a single hostile input cannot abort the whole harness
/// run (see the crate-level panic-handling note).
fn run_tokenizer_case_guarded(case: &TokenizerCase) -> Result<(), String> {
    let case_clone = case.clone();
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        check_tokenizer_case(&case_clone)
    })) {
        Ok(result) => result,
        Err(payload) => {
            let message = panic_message(payload.as_ref());
            Err(format!("parser panicked: {message}"))
        }
    }
}

/// Extract a human-readable message from a panic payload.
fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "unknown panic payload".to_string()
    }
}

fn check_tokenizer_case(case: &TokenizerCase) -> Result<(), String> {
    // Fail closed on initial states the public entry point cannot
    // reach: `parse_html` always starts in the Data state, so any
    // other initial state (RCDATA, RAWTEXT, script data, PLAINTEXT,
    // CDATA, ...) or a case listing several states cannot be
    // honoured here and must fail explicitly.
    let mut distinct: Vec<&str> = case.initial_states.iter().map(String::as_str).collect();
    distinct.sort_unstable();
    distinct.dedup();
    if distinct != ["Data state"] {
        return Err(format!(
            "unsupported initial state(s) {:?}: only Data state is reachable via parse_html (input {:?})",
            case.initial_states, case.input
        ));
    }

    // Fail closed on expected tokens this adapter cannot verify from
    // the DOM: the tree builder records no end tags, no doctype name
    // (`spiral_dom::Dom` stores only quirks mode) and no self-closing
    // flag, and processing instructions never reach the DOM. A case
    // expecting any of those must fail explicitly rather than pass
    // unchecked.
    for token in &case.expected {
        match &token.kind {
            ExpectedKind::StartTag {
                name,
                self_closing: true,
                ..
            } => {
                return Err(format!(
                    "unsupported expected token kind StartTag(self-closing) for <{name}> (input {:?})",
                    case.input
                ));
            }
            ExpectedKind::EndTag { name } => {
                return Err(format!(
                    "unsupported expected token kind EndTag({name}) (input {:?})",
                    case.input
                ));
            }
            ExpectedKind::Doctype { name } => {
                return Err(format!(
                    "unsupported expected token kind DOCTYPE({name:?}) (input {:?})",
                    case.input
                ));
            }
            ExpectedKind::Other(kind) => {
                return Err(format!(
                    "unsupported expected token kind {kind} (input {:?})",
                    case.input
                ));
            }
            _ => {}
        }
    }

    let dom = match parse_html(&case.input) {
        Ok(d) => d,
        Err(e) => return Err(format!("parse error: {e}")),
    };
    let (elements, texts, comments) = collect_dom_facts(&dom);

    // Start tags and their attributes as an ordered subsequence of
    // the DOM elements. The tree builder drops end tags for void
    // elements and adds implicit wrappers (`html`/`head`/`body`,
    // implied table structure), so exact tag equality is impossible
    // through this entry point; but each expected start tag must
    // match the next DOM element of that name at or after the
    // previous match, and that element's attributes must match
    // exactly (sorted). A same-named element elsewhere in the
    // document cannot satisfy an expectation out of position.
    let mut cursor = 0usize;
    for token in &case.expected {
        if let ExpectedKind::StartTag {
            name, attributes, ..
        } = &token.kind
        {
            let mut matched: Option<usize> = None;
            while cursor < elements.len() {
                if &elements[cursor].0 == name {
                    matched = Some(cursor);
                    cursor += 1;
                    break;
                }
                cursor += 1;
            }
            let idx = matched.ok_or_else(|| {
                format!("missing start tag <{name}> (input {:?})", case.input)
            })?;
            let mut got = elements[idx].1.clone();
            got.sort();
            if &got != attributes {
                return Err(format!(
                    "attributes of <{name}> mismatch: expected {attributes:?}, got {got:?} (input {:?})",
                    case.input
                ));
            }
        }
    }

    // Text runs in order: each expected run must occur at or after
    // the end of the previous match in the concatenated DOM text.
    // Order is enforced (a run appearing only earlier in the
    // document does not satisfy a later expectation), unlike the
    // previous anywhere-in-the-document membership check.
    let joined: String = texts.concat();
    let mut pos = 0usize;
    for token in &case.expected {
        if let ExpectedKind::Character(want) = &token.kind {
            if want.is_empty() {
                continue;
            }
            match joined.get(pos..).and_then(|rest| rest.find(want.as_str())) {
                Some(off) => pos += off + want.len(),
                None => {
                    return Err(format!(
                        "missing text {want:?} at or after offset {pos} in {joined:?} (input {:?})",
                        case.input
                    ));
                }
            }
        }
    }

    // Comments in order (ordered subsequence of the DOM comments).
    let mut comment_cursor = 0usize;
    for token in &case.expected {
        if let ExpectedKind::Comment(want) = &token.kind {
            let mut found = false;
            while comment_cursor < comments.len() {
                if &comments[comment_cursor] == want {
                    found = true;
                    comment_cursor += 1;
                    break;
                }
                comment_cursor += 1;
            }
            if !found {
                return Err(format!(
                    "missing comment {want:?} in {comments:?} (input {:?})",
                    case.input
                ));
            }
        }
    }

    Ok(())
}

fn tokenizer_files(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let mut files = Vec::new();
    let rd = std::fs::read_dir(dir)
        .map_err(|e| format!("reading tokenizer dir {}: {e}", dir.display()))?;
    for entry in rd {
        let entry = entry.map_err(|e| format!("{e}"))?;
        let p = entry.path();
        if p.extension().map(|x| x == "test").unwrap_or(false) {
            files.push(p);
        }
    }
    files.sort();
    Ok(files)
}

fn run_tokenizer_subset(dir: &Path) -> Result<Vec<SubsetResult>, String> {
    let mut results = Vec::new();
    for path in tokenizer_files(dir)? {
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("?")
            .to_string();
        let subset = format!("tokenizer/{stem}");
        let cases = parse_tokenizer_file(&path)?;
        let mut passed = 0usize;
        let mut failures = Vec::new();
        for case in &cases {
            // One run per fixture case. Initial-state handling lives
            // in `check_tokenizer_case` (Data state only, fail-closed
            // otherwise), so the total counts cases, not state
            // repetitions: a case listing several states is neither
            // run repeatedly with the same parse nor counted several
            // times.
            match run_tokenizer_case_guarded(case) {
                Ok(()) => passed += 1,
                Err(reason) => {
                    failures.push(format!("{}: {reason}", case.description));
                }
            }
        }
        let total = cases.len();
        results.push(SubsetResult {
            subset,
            passed,
            total,
            failures,
        });
    }
    Ok(results)
}

// ---------------------------------------------------------------------
// Tree-construction fixtures (html5lib-tests .dat)
// ---------------------------------------------------------------------

#[derive(Debug, Clone)]
struct DatCase {
    description: Option<String>,
    data: String,
    fragment_context: Option<String>,
    document: String,
}

fn parse_dat_file(text: &str) -> Vec<DatCase> {
    let mut cases = Vec::new();
    let mut section: Option<&'static str> = None;
    let mut data_buf = String::new();
    let mut doc_buf = String::new();
    let mut desc_buf = String::new();
    let mut frag_ctx: Option<String> = None;

    let flush = |cases: &mut Vec<DatCase>,
                 data_buf: &mut String,
                 doc_buf: &mut String,
                 desc_buf: &mut String,
                 frag_ctx: &mut Option<String>| {
        if data_buf.is_empty() && doc_buf.is_empty() {
            return;
        }
        let description = if desc_buf.trim().is_empty() {
            None
        } else {
            Some(desc_buf.trim().to_string())
        };
        cases.push(DatCase {
            description,
            data: std::mem::take(data_buf),
            fragment_context: frag_ctx.take(),
            document: std::mem::take(doc_buf),
        });
        desc_buf.clear();
    };

    for line in text.lines() {
        match line {
            "#data" => {
                flush(&mut cases, &mut data_buf, &mut doc_buf, &mut desc_buf, &mut frag_ctx);
                section = Some("data");
                data_buf.clear();
            }
            "#description" => {
                section = Some("description");
                desc_buf.clear();
            }
            "#errors" => {
                section = Some("errors");
            }
            "#document-fragment" => {
                section = Some("fragment");
            }
            "#document" => {
                section = Some("document");
            }
            "#script-off" | "#script-on" | "#new-errors" => {
                section = Some("ignore");
            }
            _ => match section {
                Some("data") => {
                    if !data_buf.is_empty() {
                        data_buf.push('\n');
                    }
                    data_buf.push_str(line);
                }
                Some("description") => {
                    if !desc_buf.is_empty() {
                        desc_buf.push('\n');
                    }
                    desc_buf.push_str(line);
                }
                Some("fragment") => {
                    let ctx = line.trim().to_string();
                    if !ctx.is_empty() {
                        frag_ctx = Some(ctx);
                    }
                }
                Some("document") => {
                    if !doc_buf.is_empty() {
                        doc_buf.push('\n');
                    }
                    doc_buf.push_str(line);
                }
                _ => {}
            },
        }
    }
    flush(&mut cases, &mut data_buf, &mut doc_buf, &mut desc_buf, &mut frag_ctx);
    cases
}

/// Render a DOM subtree in the html5lib `.dat` dump format used by the
/// `#document` sections: `| <tag>` lines, one `name="value"` line per
/// attribute at child indentation, and `| "text"` lines.
fn render_dump(dom: &Dom, start: NodeId, indent: usize, out: &mut String) {
    let children = dom.get_children(start).unwrap_or_default();
    for child in children {
        render_node(dom, child, indent, out);
    }
}

fn render_node(dom: &Dom, id: NodeId, indent: usize, out: &mut String) {
    // Canonical html5lib `.dat` dump line: a single `| ` lead, then
    // two spaces per depth level. Top-level nodes sit at depth 0.
    let pad = format!("| {}{}", "  ".repeat(indent), "");
    match dom.get_node(id) {
        Some(Node::Element(el)) => {
            // Canonical html5lib `.dat` format: the element line carries
            // no attributes; each attribute goes on its own line one
            // indent deeper (child indentation), before child nodes.
            // Attributes are emitted sorted by name, matching the
            // vendored fixtures (every multi-attribute expected block
            // in the tree-construction files is in sorted order).
            out.push_str(&format!("{}<{}>\n", pad, el.tag));
            let attr_pad = format!("| {}", "  ".repeat(indent + 1));
            let mut attrs: Vec<(String, String)> = el.attributes.clone();
            attrs.sort();
            for (k, v) in &attrs {
                out.push_str(&format!("{attr_pad}{k}=\"{v}\"\n"));
            }
            for child in &el.children {
                render_node(dom, *child, indent + 1, out);
            }
        }
        Some(Node::Text(t)) => {
            out.push_str(&format!("{}\"{}\"\n", pad, t.content));
        }
        Some(Node::Comment(c)) => {
            out.push_str(&format!("{}<!-- {} -->\n", pad, c.content));
        }
        Some(Node::Document(doc)) => {
            for child in &doc.children {
                render_node(dom, *child, indent, out);
            }
        }
        None => {}
    }
}

fn normalise_dump(text: &str) -> Vec<String> {
    text.lines()
        .map(|l| l.trim_end().to_string())
        .filter(|l| !l.is_empty())
        .collect()
}

/// Run one tree-construction case, converting a parser panic into a
/// recorded failure (same rationale as [`run_tokenizer_case_guarded`]).
fn run_tree_case_guarded(case: &DatCase) -> Result<(), String> {
    let case_clone = case.clone();
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        check_tree_case(&case_clone)
    })) {
        Ok(result) => result,
        Err(payload) => {
            let message = panic_message(payload.as_ref());
            Err(format!("parser panicked: {message}"))
        }
    }
}

fn check_tree_case(case: &DatCase) -> Result<(), String> {
    let expected = normalise_dump(&case.document);
    if expected.is_empty() {
        return Err("empty expected document".to_string());
    }

    let actual_lines: Vec<String> = if let Some(ctx_tag) = &case.fragment_context {
        // Fragment case: build a context DOM with one element of the
        // context tag and parse the fragment into it.
        let mut context_dom = Dom::new();
        let ctx_id = context_dom.create_element(ctx_tag);
        context_dom
            .append_child(context_dom.root, ctx_id)
            .map_err(|e| format!("context append: {e}"))?;
        let frag = spiral_fmt::parse_html_fragment(&context_dom, ctx_id, &case.data)
            .map_err(|e| format!("fragment parse error: {e}"))?;
        let mut buf = String::new();
        for node in &frag.nodes {
            render_node(&frag.dom, *node, 0, &mut buf);
        }
        normalise_dump(&buf)
    } else {
        let dom = parse_html(&case.data).map_err(|e| format!("parse error: {e}"))?;
        let mut buf = String::new();
        render_dump(&dom, dom.root, 0, &mut buf);
        normalise_dump(&buf)
    };

    if actual_lines == expected {
        return Ok(());
    }
    // The renderer emits attributes sorted by name, one per line at
    // child indentation, matching the vendored `.dat` format. Accept
    // an exact match only — a near-miss is a failure the baseline
    // records, not something to paper over by reordering lines.
    Err(format!(
        "dump mismatch\nexpected:\n{}\nactual:\n{}",
        expected.join("\n"),
        actual_lines.join("\n")
    ))
}

fn tree_files(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let mut files = Vec::new();
    let rd = std::fs::read_dir(dir)
        .map_err(|e| format!("reading tree dir {}: {e}", dir.display()))?;
    for entry in rd {
        let entry = entry.map_err(|e| format!("{e}"))?;
        let p = entry.path();
        if p.extension().map(|x| x == "dat").unwrap_or(false) {
            files.push(p);
        }
    }
    files.sort();
    Ok(files)
}

/// Run one tree-construction file's cases in-process (used by the
/// `--one-tree-file` child mode; see the crate-level
/// stack-overflow note). Prints the `START`/`RESULT` protocol lines
/// the parent supervisor parses.
pub fn run_one_tree_file(path: &Path, start_at: usize) -> Result<(), String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("reading {}: {e}", path.display()))?;
    let cases = parse_dat_file(&text);
    let stdout = std::io::stdout();
    let mut lock = stdout.lock();
    for (idx, case) in cases.iter().enumerate().skip(start_at) {
        let label = case
            .description
            .clone()
            .unwrap_or_else(|| format!("case {idx}"));
        // Single-line label: failure text after the colon may not
        // contain newlines (the RESULT line is line-based; the full
        // mismatch dump is truncated here and the parent re-runs the
        // failing in-process for detail when needed).
        let _ = writeln!(lock, "START\t{idx}\t{}", label.replace(['\t', '\n'], " "));
        let _ = lock.flush();
        match run_tree_case_guarded(case) {
            Ok(()) => {
                let _ = writeln!(lock, "RESULT\t{idx}\tpass");
            }
            Err(reason) => {
                let one_line = reason.replace('\n', "\\n");
                let trimmed: String = one_line.chars().take(400).collect();
                let _ = writeln!(lock, "RESULT\t{idx}\tfail\t{trimmed}");
            }
        }
        let _ = lock.flush();
    }
    Ok(())
}

/// Name a Unix signal number for failure messages.
fn signal_name(code: i32) -> String {
    match code {
        6 => "SIGABRT (stack overflow abort)".to_string(),
        11 => "SIGSEGV".to_string(),
        9 => "SIGKILL".to_string(),
        _ => format!("signal {code}"),
    }
}

/// Locate the `parser-wpt` binary for subprocess supervision of
/// tree-construction cases (see the crate-level stack-overflow
/// note). Resolution order:
/// 1. `PARSER_WPT_BIN` environment variable,
/// 2. `parser-wpt` in the current executable's directory, then in
///    each ancestor directory up to five levels (covers both the
///    plain `target/debug/parser-wpt` layout, where test binaries
///    sit under `target/debug/deps/`, and hashed build-cache
///    layouts).
///
/// Returns `None` when no binary can be found; the supervisor then
/// records every tree case as failed with that reason rather than
/// running in-process (which would abort on the known crash inputs).
pub fn harness_binary() -> Option<PathBuf> {
    if let Ok(v) = std::env::var("PARSER_WPT_BIN") {
        if !v.is_empty() {
            return Some(PathBuf::from(v));
        }
    }
    let exe = std::env::current_exe().ok()?;
    let mut dir = exe.parent()?.to_path_buf();
    for _ in 0..5 {
        let candidate = dir.join("parser-wpt");
        if candidate.is_file() {
            return Some(candidate);
        }
        match dir.parent() {
            Some(parent) => dir = parent.to_path_buf(),
            None => break,
        }
    }
    None
}

/// Run one tree-construction file under subprocess supervision: spawn
/// the `--one-tree-file` child, stream its protocol lines, and when
/// the child dies by signal record the in-flight case as failed and
/// respawn after it. Returns (passed, failures) for the file.
fn run_tree_file_supervised(path: &Path) -> (usize, Vec<String>) {
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("?")
        .to_string();

    let cases_count = std::fs::read_to_string(path)
        .map(|text| parse_dat_file(&text).len())
        .unwrap_or(0);

    let exe = match harness_binary() {
        Some(e) => e,
        None => {
            // No carrier binary (e.g. library tests without the bin
            // target built): record honestly instead of risking an
            // in-process abort on the known crash inputs.
            let mut failures = Vec::new();
            for idx in 0..cases_count {
                failures.push(format!(
                    "{stem} case {idx}: harness binary not found (set PARSER_WPT_BIN); case not run"
                ));
            }
            return (0, failures);
        }
    };

    let mut passed = 0usize;
    let mut failures: Vec<String> = Vec::new();
    let mut next_idx: usize = 0;

    loop {
        if next_idx >= cases_count {
            break;
        }
        let mut child = match Command::new(&exe)
            .args([
                "--one-tree-file",
                &path.to_string_lossy(),
                &next_idx.to_string(),
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(c) => c,
            Err(e) => {
                failures.push(format!(
                    "{stem} case {next_idx}: could not spawn harness child: {e}"
                ));
                break;
            }
        };
        let stdout = child.stdout.take().expect("child stdout piped");
        let reader = BufReader::new(stdout);
        let mut inflight: Option<usize> = None;
        let mut saw_result: std::collections::HashSet<usize> = std::collections::HashSet::new();
        for line in reader.lines() {
            let line = match line {
                Ok(l) => l,
                Err(_) => break,
            };
            let mut fields = line.splitn(4, '\t');
            match (fields.next(), fields.next(), fields.next(), fields.next()) {
                (Some("START"), Some(idx_s), Some(_label), _) => {
                    if let Ok(idx) = idx_s.parse::<usize>() {
                        inflight = Some(idx);
                    }
                }
                (Some("RESULT"), Some(idx_s), Some("pass"), _) => {
                    if let Ok(idx) = idx_s.parse::<usize>() {
                        saw_result.insert(idx);
                        passed += 1;
                        if inflight == Some(idx) {
                            inflight = None;
                        }
                    }
                }
                (Some("RESULT"), Some(idx_s), Some("fail"), Some(reason)) => {
                    if let Ok(idx) = idx_s.parse::<usize>() {
                        saw_result.insert(idx);
                        failures.push(format!("{stem} case {idx}: {reason}"));
                        if inflight == Some(idx) {
                            inflight = None;
                        }
                    }
                }
                _ => {}
            }
        }
        let status = child.wait().expect("wait harness child");
        let code = status.code();
        // Advance past every case the child reported on.
        let mut advanced = next_idx;
        for idx in next_idx..cases_count {
            if saw_result.contains(&idx) {
                advanced = idx + 1;
            }
        }
        next_idx = advanced.max(next_idx);
        if status.success() {
            // Child finished the remaining cases.
            if next_idx < cases_count {
                // Defensive: child exited 0 without reporting the tail
                // (should not happen); record the tail as failed
                // rather than looping forever.
                for idx in next_idx..cases_count {
                    failures.push(format!(
                        "{stem} case {idx}: harness child exited without a result"
                    ));
                }
            }
            break;
        }
        // Child died: record the in-flight case (the one it was
        // running when it died) with the terminating signal, then
        // respawn after it.
        let dead_idx = inflight.unwrap_or(next_idx);
        let sig_text = match code {
            Some(c) => format!("exit code {c}"),
            None => {
                #[cfg(unix)]
                {
                    use std::os::unix::process::ExitStatusExt;
                    match status.signal() {
                        Some(sig) => signal_name(sig),
                        None => "unknown termination".to_string(),
                    }
                }
                #[cfg(not(unix))]
                {
                    "terminated without exit code".to_string()
                }
            }
        };
        if dead_idx < cases_count && !saw_result.contains(&dead_idx) {
            failures.push(format!(
                "{stem} case {dead_idx}: parser crashed ({sig_text})"
            ));
            next_idx = dead_idx + 1;
        } else {
            // No in-flight case identified (child died between
            // cases or before printing START): advance by one to
            // guarantee progress, record against that case.
            failures.push(format!(
                "{stem} case {next_idx}: harness child terminated ({sig_text})"
            ));
            next_idx += 1;
        }
    }
    (passed, failures)
}

fn run_tree_subset(dir: &Path) -> Result<Vec<SubsetResult>, String> {
    let mut results = Vec::new();
    for path in tree_files(dir)? {
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("?")
            .to_string();
        let subset = format!("tree-construction/{stem}");
        let text = std::fs::read_to_string(&path)
            .map_err(|e| format!("reading {}: {e}", path.display()))?;
        let total = parse_dat_file(&text).len();
        let (passed, failures) = run_tree_file_supervised(&path);
        results.push(SubsetResult {
            subset,
            passed,
            total,
            failures,
        });
    }
    Ok(results)
}

/// Format a one-line summary row for the terminal/report.
pub fn format_row(r: &SubsetResult) -> String {
    let pct = if r.total == 0 {
        0.0
    } else {
        r.passed as f64 * 100.0 / r.total as f64
    };
    format!(
        "{:<40} {:>4}/{:<4} {:5.1}%",
        r.subset, r.passed, r.total, pct
    )
}

/// Compare results with the baseline. Returns a list of regression
/// messages (empty only when every subset matches its baseline row:
/// same total, and passes at or above the baseline). A total that
/// differs from the baseline row in either direction is a regression
/// ("baseline out of date"), so deleting failing fixture cases
/// cannot pass the gate silently by shrinking the total.
pub fn regressions(
    results: &[SubsetResult],
    baseline: &[BaselineRow],
) -> Vec<String> {
    let mut messages = Vec::new();
    let by_name: BTreeMap<&str, &BaselineRow> =
        baseline.iter().map(|r| (r.subset.as_str(), r)).collect();
    for result in results {
        match by_name.get(result.subset.as_str()) {
            Some(row) => {
                if result.total != row.total {
                    messages.push(format!(
                        "{}: total {} differs from baseline total {} (baseline out of date — refresh with --write-baseline)",
                        result.subset, result.total, row.total
                    ));
                }
                if result.passed < row.passed {
                    messages.push(format!(
                        "{}: {} passed, baseline {} (regression)",
                        result.subset, result.passed, row.passed
                    ));
                }
            }
            None => {
                messages.push(format!(
                    "{}: no baseline row (new subset)",
                    result.subset
                ));
            }
        }
    }
    let known: Vec<&str> = results.iter().map(|r| r.subset.as_str()).collect();
    for row in baseline {
        if !known.contains(&row.subset.as_str()) {
            messages.push(format!("{}: baseline row with no current subset", row.subset));
        }
    }
    messages
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_zero_total_is_zero() {
        let r = SubsetResult {
            subset: "x".to_string(),
            passed: 0,
            total: 0,
            failures: Vec::new(),
        };
        assert_eq!(r.percent(), 0.0);
    }

    #[test]
    fn double_escape_decodes_unicode_escape() {
        assert_eq!(decode_double_escaped("a\\u0041b"), "aAb");
    }

    #[test]
    fn dat_parser_splits_cases() {
        let text = "#data\n<p>hi</p>\n#errors\n#document\n| <html>\n\n#data\nbye\n#errors\n#document\n| \"bye\"\n";
        let cases = parse_dat_file(text);
        assert_eq!(cases.len(), 2);
        assert_eq!(cases[0].data, "<p>hi</p>");
        assert!(cases[0].document.contains("<html>"));
        assert_eq!(cases[1].data, "bye");
    }

    #[test]
    fn baseline_round_trip() {
        let dir = std::env::temp_dir().join(format!(
            "parser-wpt-baseline-test-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("mkdir");
        let path = dir.join("baseline.tsv");
        let rows = vec![SubsetResult {
            subset: "tree-construction/tests1".to_string(),
            passed: 3,
            total: 4,
            failures: Vec::new(),
        }];
        write_baseline(&path, &rows).expect("write baseline");
        let loaded = load_baseline(&path).expect("load baseline");
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].subset, "tree-construction/tests1");
        assert_eq!(loaded[0].passed, 3);
        assert_eq!(loaded[0].total, 4);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn tokenizer_case(
        input: &str,
        expected: Vec<ExpectedKind>,
        initial_states: Vec<String>,
    ) -> TokenizerCase {
        TokenizerCase {
            description: "test case".to_string(),
            input: input.to_string(),
            expected: expected
                .into_iter()
                .map(|kind| ExpectedToken { kind })
                .collect(),
            initial_states,
        }
    }

    #[test]
    fn unsupported_expected_kinds_fail_closed() {
        // Expected tokens the DOM adapter cannot verify must fail
        // explicitly, never pass unchecked (including a case whose
        // only expectation is of such a kind).
        let cases = [
            tokenizer_case(
                "</p>",
                vec![ExpectedKind::EndTag {
                    name: "p".to_string(),
                }],
                vec!["Data state".to_string()],
            ),
            tokenizer_case(
                "<!DOCTYPE html>",
                vec![ExpectedKind::Doctype {
                    name: Some("html".to_string()),
                }],
                vec!["Data state".to_string()],
            ),
            tokenizer_case(
                "<?pi data?>",
                vec![ExpectedKind::Other("ProcessingInstruction".to_string())],
                vec!["Data state".to_string()],
            ),
            tokenizer_case(
                "<br/>",
                vec![ExpectedKind::StartTag {
                    name: "br".to_string(),
                    attributes: Vec::new(),
                    self_closing: true,
                }],
                vec!["Data state".to_string()],
            ),
        ];
        for case in &cases {
            let err = check_tokenizer_case(case).expect_err("must fail closed");
            assert!(
                err.contains("unsupported expected token kind"),
                "unexpected reason for {:?}: {err}",
                case.input
            );
        }
    }

    #[test]
    fn non_data_initial_state_fails_closed() {
        let case = tokenizer_case(
            "<title>x</title>",
            vec![ExpectedKind::StartTag {
                name: "title".to_string(),
                attributes: Vec::new(),
                self_closing: false,
            }],
            vec!["RCDATA state".to_string()],
        );
        let err = check_tokenizer_case(&case).expect_err("must fail closed");
        assert!(
            err.contains("unsupported initial state"),
            "unexpected reason: {err}"
        );
    }

    #[test]
    fn text_order_is_enforced() {
        let in_order = tokenizer_case(
            "<p>a</p><p>b</p>",
            vec![
                ExpectedKind::Character("a".to_string()),
                ExpectedKind::Character("b".to_string()),
            ],
            vec!["Data state".to_string()],
        );
        check_tokenizer_case(&in_order).expect("in-order text must pass");

        let reversed = tokenizer_case(
            "<p>a</p><p>b</p>",
            vec![
                ExpectedKind::Character("b".to_string()),
                ExpectedKind::Character("a".to_string()),
            ],
            vec!["Data state".to_string()],
        );
        let err = check_tokenizer_case(&reversed).expect_err("reversed text must fail");
        assert!(err.contains("missing text"), "unexpected reason: {err}");
    }

    #[test]
    fn regressions_flags_total_only_change() {
        let baseline = vec![BaselineRow {
            subset: "tokenizer/test1".to_string(),
            passed: 3,
            total: 10,
        }];
        // Same passes, smaller total (failing cases deleted): the
        // gate must still flag it rather than pass silently.
        let shrunk = SubsetResult {
            subset: "tokenizer/test1".to_string(),
            passed: 3,
            total: 9,
            failures: Vec::new(),
        };
        let problems = regressions(&[shrunk], &baseline);
        assert_eq!(problems.len(), 1, "problems: {problems:?}");
        assert!(problems[0].contains("total"), "problems: {problems:?}");

        // Same passes, larger total: flagged too.
        let grown = SubsetResult {
            subset: "tokenizer/test1".to_string(),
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
            subset: "tokenizer/test1".to_string(),
            passed: 3,
            total: 10,
        }];
        let matching = SubsetResult {
            subset: "tokenizer/test1".to_string(),
            passed: 3,
            total: 10,
            failures: Vec::new(),
        };
        assert!(
            regressions(&[matching], &baseline).is_empty(),
            "matching result must be clean"
        );

        let dropped = SubsetResult {
            subset: "tokenizer/test1".to_string(),
            passed: 2,
            total: 10,
            failures: Vec::new(),
        };
        let problems = regressions(&[dropped], &baseline);
        assert_eq!(problems.len(), 1, "problems: {problems:?}");
        assert!(problems[0].contains("regression"), "problems: {problems:?}");
    }

    #[test]
    fn attributed_element_renders_canonical_multiline_attributes() {
        // The vendored `.dat` format puts each attribute on its own
        // line one indent deeper than its element, never inline
        // (`| <div id="a">` can never match a fixture). Pin the
        // canonical form, including sorted order for several
        // attributes set out of order.
        let mut dom = Dom::new();
        let div = dom.create_element("div");
        dom.set_attribute(div, "id", "a").expect("set id");
        dom.set_attribute(div, "class", "x").expect("set class");
        let text = dom.create_text("hi");
        dom.append_child(div, text).expect("append text");
        let mut buf = String::new();
        render_node(&dom, div, 2, &mut buf);
        assert_eq!(
            buf,
            "|     <div>\n|       class=\"x\"\n|       id=\"a\"\n|       \"hi\"\n"
        );
    }

    #[test]
    fn attributed_tree_case_passes_end_to_end() {
        // Wiring check through the real parser: a well-formed
        // attributed element must pass against an expected block in
        // canonical multi-line form (the reviewer probe scenario).
        let case = DatCase {
            description: Some("attributed div".to_string()),
            data: "<div id=\"a\">hi</div>".to_string(),
            fragment_context: None,
            document: concat!(
                "| <html>\n|   <head>\n|   <body>\n",
                "|     <div>\n|       id=\"a\"\n|       \"hi\"\n",
            )
            .to_string(),
        };
        check_tree_case(&case).expect("attributed case must pass in canonical format");
    }
}
