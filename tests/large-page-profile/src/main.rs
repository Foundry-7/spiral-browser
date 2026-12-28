//! Dev-only large-page renderer profiling harness (task M3-86).
//!
//! Reproduces hermetically the slow first-frame load found
//! live on 2026-12-26 (desktop Wikipedia article, renderer
//! at 100% CPU for over 2½ minutes with no frame): a
//! deterministically generated page at Wikipedia-article
//! scale — thousands of DOM nodes under several thousand
//! author CSS rules — driven through the same phase calls
//! the renderer load path uses (`slice.rs`):
//! parse HTML, collect and parse `<style>` CSS, Gyre
//! layout, paint to a display list, then tiled software
//! raster of one 1024×768 viewport (the shell default).
//! Each phase is timed separately; layout/paint/raster
//! repeat and report the best (minimum) run, the closest
//! proxy for one cold load with warm caches excluded from
//! the comparison. No network is involved.
//!
//! The binary exits non-zero when the fixture fails an
//! integrity check (node/rule counts, a non-trivial page
//! height, paint ops, visible ink) or when the best total
//! pipeline time exceeds the budget below. The budget is
//! deliberately generous (tens of seconds against a
//! measured value near one second on the development
//! machine): it exists to fail the multi-minute
//! no-first-frame regression this harness was built for,
//! not to microbenchmark CI hardware.
//!
//! Usage:
//!   large-page-profile [--reps N]

use std::process::ExitCode;
use std::time::{Duration, Instant};

/// Shell-default viewport (`TabState::DEFAULT_VIEWPORT`).
const VIEWPORT_W: f32 = 1024.0;
const VIEWPORT_H: f32 = 768.0;

/// Total-pipeline budget for the best run (see module docs).
const BUDGET: Duration = Duration::from_secs(30);

fn main() -> ExitCode {
    // Generous stack, mirroring layout-wpt: layout walks can
    // recurse deeply on nested documents.
    let handle = std::thread::Builder::new()
        .name("large-page-profile".to_string())
        .stack_size(256 * 1024 * 1024)
        .spawn(run)
        .expect("spawn harness thread");
    match handle.join() {
        Ok(code) => code,
        Err(_) => {
            eprintln!("large-page-profile: harness thread panicked");
            ExitCode::from(2)
        }
    }
}

/// One phase's timing over its repetitions.
struct Phase {
    name: &'static str,
    best: Duration,
}

impl Phase {
    fn millis(&self) -> f64 {
        self.best.as_secs_f64() * 1000.0
    }
}

fn run() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut reps = 3usize;
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--reps" {
            let Some(value) = args.get(i + 1) else {
                eprintln!("large-page-profile: --reps needs a value");
                return ExitCode::from(2);
            };
            match value.parse::<usize>() {
                Ok(n) if n >= 1 => reps = n,
                _ => {
                    eprintln!(
                        "large-page-profile: --reps value {value:?} is not a positive integer"
                    );
                    return ExitCode::from(2);
                }
            }
            i += 2;
        } else {
            eprintln!("large-page-profile: unknown argument {:?}", args[i]);
            return ExitCode::from(2);
        }
    }

    let fixture = generate_fixture();
    println!(
        "fixture\tbytes={}\tcss_rules={}\tsections={}",
        fixture.html.len(),
        fixture.rule_count,
        SECTIONS
    );

    // Phase 1: HTML parse.
    let started = Instant::now();
    let dom = match spiral_fmt::parse_html(&fixture.html) {
        Ok(dom) => dom,
        Err(e) => {
            eprintln!("large-page-profile: HTML parse failed: {e}");
            return ExitCode::from(2);
        }
    };
    let parse = Phase {
        name: "parse-html",
        best: started.elapsed(),
    };

    let (nodes, elements, texts) = count_nodes(&dom);
    println!("dom\ttotal={nodes}\telements={elements}\ttext={texts}");

    // Phase 2: collect <style> text (renderer M3-50 collection)
    // and parse it as the author stylesheet.
    let started = Instant::now();
    let stylesheet = match collect_stylesheet(&dom) {
        Ok(sheet) => sheet,
        Err(e) => {
            eprintln!("large-page-profile: stylesheet collection failed: {e}");
            return ExitCode::from(2);
        }
    };
    let style_phase = Phase {
        name: "parse-css",
        best: started.elapsed(),
    };
    println!("stylesheet\trules={}", stylesheet.rules.len());

    // Integrity: the fixture must stay at article scale. These
    // bounds are loose on purpose (they catch a generator or
    // parser change that silently shrinks the page, not exact
    // counts, which belong to the research note).
    let problems = integrity_problems(nodes, elements);
    if !problems.is_empty() {
        for p in &problems {
            eprintln!("large-page-profile: integrity: {p}");
        }
        return ExitCode::FAILURE;
    }

    // Phases 3-5: layout, paint, raster, repeated; best wins.
    let mut layout_best: Option<Phase> = None;
    let mut paint_best: Option<Phase> = None;
    let mut raster_best: Option<Phase> = None;
    let mut page_height = 0.0f32;
    let mut op_count = 0usize;
    let mut ink_pixels = 0usize;
    for _ in 0..reps {
        let started = Instant::now();
        let layout = match spiral_gyre::LayoutEngine::new(VIEWPORT_W, VIEWPORT_H)
            .layout(&dom, &stylesheet)
        {
            Ok(layout) => layout,
            Err(e) => {
                eprintln!("large-page-profile: layout failed: {e}");
                return ExitCode::from(2);
            }
        };
        let layout_dur = started.elapsed();
        page_height = layout_page_height(&layout);

        let started = Instant::now();
        let list = match spiral_paint::PaintEngine::new().paint(&dom, &layout, &stylesheet) {
            Ok(list) => list,
            Err(e) => {
                eprintln!("large-page-profile: paint failed: {e}");
                return ExitCode::from(2);
            }
        };
        let paint_dur = started.elapsed();
        op_count = list.ops.len();

        let started = Instant::now();
        let mut cache = match spiral_render::TileCache::new(
            spiral_render::TileCache::DEFAULT_TILE_SIZE,
            spiral_render::TileCache::DEFAULT_CAPACITY,
        ) {
            Ok(cache) => cache,
            Err(e) => {
                eprintln!("large-page-profile: tile cache init failed: {e}");
                return ExitCode::from(2);
            }
        };
        let mut dirty = spiral_paint::DirtyRegion::new();
        dirty.mark(spiral_paint::PaintRect::new(
            0.0, 0.0, VIEWPORT_W, VIEWPORT_H,
        ));
        let frame = match cache.render(
            &list,
            VIEWPORT_W as u32,
            VIEWPORT_H as u32,
            [255, 255, 255, 255],
            &dirty,
        ) {
            Ok(frame) => frame,
            Err(e) => {
                eprintln!("large-page-profile: raster failed: {e}");
                return ExitCode::from(2);
            }
        };
        let raster_dur = started.elapsed();
        ink_pixels = frame
            .pixels()
            .iter()
            .filter(|px| **px != [255, 255, 255, 255])
            .count();

        keep_best(&mut layout_best, "layout", layout_dur);
        keep_best(&mut paint_best, "paint", paint_dur);
        keep_best(&mut raster_best, "raster", raster_dur);
    }

    let layout = layout_best.expect("at least one rep ran");
    let paint = paint_best.expect("at least one rep ran");
    let raster = raster_best.expect("at least one rep ran");

    println!("result\tpage_height={page_height:.0}\tops={op_count}\tink_pixels={ink_pixels}");
    for phase in [&parse, &style_phase, &layout, &paint, &raster] {
        println!("phase\t{}\t{:.1}ms", phase.name, phase.millis());
    }
    let total_ms =
        parse.millis() + style_phase.millis() + layout.millis() + paint.millis() + raster.millis();
    println!("phase\ttotal\t{total_ms:.1}ms");
    println!("reps\t{reps} (best of)");

    if page_height <= VIEWPORT_H || op_count == 0 || ink_pixels == 0 {
        eprintln!(
            "large-page-profile: integrity: page_height={page_height} op_count={op_count} \
             ink_pixels={ink_pixels} does not look like a rendered article page"
        );
        return ExitCode::FAILURE;
    }
    if Duration::from_secs_f64(total_ms / 1000.0) > BUDGET {
        eprintln!(
            "large-page-profile: BUDGET EXCEEDED: best total {total_ms:.1}ms > {}ms \
             (layout {:.1}ms, paint {:.1}ms) — the no-first-frame regression class",
            BUDGET.as_millis(),
            layout.millis(),
            paint.millis()
        );
        return ExitCode::FAILURE;
    }
    println!(
        "large-page-profile: within budget ({total_ms:.1}ms <= {}ms)",
        BUDGET.as_millis()
    );
    ExitCode::SUCCESS
}

fn keep_best(slot: &mut Option<Phase>, name: &'static str, dur: Duration) {
    match slot {
        Some(existing) if existing.best <= dur => {}
        _ => {
            *slot = Some(Phase { name, best: dur });
        }
    }
}

fn integrity_problems(nodes: usize, elements: usize) -> Vec<String> {
    let mut problems = Vec::new();
    if nodes < 4000 {
        problems.push(format!(
            "only {nodes} DOM nodes (expected article scale, >= 4000)"
        ));
    }
    if elements < 2000 {
        problems.push(format!(
            "only {elements} elements (expected article scale, >= 2000)"
        ));
    }
    problems
}

fn count_nodes(dom: &spiral_dom::Dom) -> (usize, usize, usize) {
    fn walk(dom: &spiral_dom::Dom, id: spiral_dom::NodeId, acc: &mut (usize, usize, usize)) {
        acc.0 += 1;
        match dom.node_kind(id) {
            Some(spiral_dom::NodeKind::Element) => acc.1 += 1,
            Some(spiral_dom::NodeKind::Text) => acc.2 += 1,
            _ => {}
        }
        for child in dom.get_children(id).unwrap_or_default() {
            walk(dom, child, acc);
        }
    }
    let mut acc = (0, 0, 0);
    walk(dom, dom.root, &mut acc);
    acc
}

/// Bottom edge of the laid-out page (mirrors `slice.rs`
/// `layout_page_height`).
fn layout_page_height(root: &spiral_gyre::LayoutNode) -> f32 {
    fn bottom(node: &spiral_gyre::LayoutNode) -> f32 {
        let model = &node.box_model;
        let own = model.content.y
            + model.content.height
            + model.padding.bottom
            + model.border.bottom
            + model.margin.bottom;
        node.children.iter().map(bottom).fold(own, f32::max)
    }
    bottom(root).max(0.0)
}

/// The author stylesheet for the fixture document: its
/// `<style>` blocks concatenated in document order (the
/// renderer's M3-50 collection, as in layout-wpt).
fn collect_stylesheet(dom: &spiral_dom::Dom) -> Result<spiral_fmt::Stylesheet, String> {
    let mut css = String::new();
    collect_style_text(dom, dom.root, &mut css);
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

// ------------------------------------------------------------
// Fixture generation (deterministic; no external input)
// ------------------------------------------------------------

/// Article sections generated (each with heading, nested
/// blocks and several paragraphs).
const SECTIONS: usize = 90;

/// The generated fixture document and its author-rule count.
struct Fixture {
    html: String,
    rule_count: usize,
}

/// Tiny deterministic PRNG (splitmix-style step on one u64):
/// the fixture must be byte-identical on every run and
/// platform, so no OS randomness and no hash iteration.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    fn pick<'a>(&mut self, items: &[&'a str]) -> &'a str {
        items[self.below(items.len())]
    }
}

const WORDS: &[&str] = &[
    "the",
    "film",
    "story",
    "follows",
    "young",
    "motorcycle",
    "rider",
    "decades",
    "after",
    "war",
    "city",
    "forces",
    "secret",
    "project",
    "powers",
    "group",
    "friends",
    "journey",
    "across",
    "destroyed",
    "landscape",
    "toward",
    "coast",
    "where",
    "family",
    "learns",
    "truth",
    "about",
    "past",
    "while",
    "government",
    "agents",
    "hunt",
    "powerful",
    "child",
    "whose",
    "abilities",
    "threaten",
    "order",
    "beneath",
    "streets",
    "neo",
    "tokyo",
    "remains",
    "haunted",
    "memory",
    "loss",
    "hope",
    "director",
    "writer",
    "premiere",
    "festival",
    "critics",
    "praised",
    "animation",
    "frame",
    "detail",
    "influence",
    "generations",
    "artists",
    "award",
    "screening",
    "audience",
    "response",
    "production",
    "began",
    "years",
    "before",
    "release",
    "studio",
    "team",
    "hundreds",
    "drawings",
    "paintings",
    "photographs",
    "reference",
    "material",
    "archive",
    "article",
    "section",
    "history",
    "based",
    "sources",
    "reading",
    "notes",
    "further",
    "links",
];

fn sentence(rng: &mut Rng) -> String {
    let count = 8 + rng.below(10);
    let mut out = String::new();
    for i in 0..count {
        if i > 0 {
            out.push(' ');
        }
        out.push_str(rng.pick(WORDS));
    }
    out.push('.');
    // Capitalise the first letter, keeping generation simple.
    let mut chars = out.chars();
    match chars.next() {
        Some(first) => first.to_ascii_uppercase().to_string() + chars.as_str(),
        None => out,
    }
}

fn generate_fixture() -> Fixture {
    let mut rng = Rng(0x4D33_8626_5445_74ED);
    let mut rule_count = 0usize;
    let css = generate_css(&mut rule_count);

    let mut html = String::with_capacity(640 * 1024);
    html.push_str("<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">");
    html.push_str("<title>Generated large article fixture</title><style>");
    html.push_str(&css);
    html.push_str("</style></head><body>");

    // Site header/navigation.
    html.push_str("<div class=\"site-header c1\"><div class=\"header-inner\">");
    html.push_str(
        "<div class=\"logo\">Spiral Archive</div><div class=\"search-box\">Search articles</div>",
    );
    html.push_str("<ul class=\"nav-list\">");
    for i in 0..24 {
        html.push_str(&format!(
            "<li class=\"nav-item c{}\"><a href=\"/wiki/Page_{i}\">Section {i}</a></li>",
            i % 60
        ));
    }
    html.push_str("</ul></div></div>");

    // Flex toolbar (exercises flex intrinsic sizing and layout).
    html.push_str("<div class=\"toolbar c2\">");
    for i in 0..8 {
        html.push_str(&format!("<div class=\"tool c{}\">Tool {i}</div>", i % 40));
    }
    html.push_str("</div>");

    html.push_str("<div id=\"content\" class=\"article c3\">");
    html.push_str("<h1 class=\"page-title\">The Motorcycle Film Article</h1>");
    html.push_str("<p class=\"lede c4\">");
    for _ in 0..3 {
        html.push_str(&sentence(&mut rng));
        html.push(' ');
    }
    html.push_str("</p>");

    // Floated infobox table (shrink-to-fit intrinsic sizing).
    html.push_str("<table class=\"infobox c5\"><tbody>");
    for row in 0..14 {
        html.push_str(&format!(
            "<tr><th class=\"c{}\">Field {row}</th><td class=\"c{}\"><a href=\"/wiki/Topic_{row}\">Value {row}</a></td></tr>",
            row % 50,
            (row * 3) % 50
        ));
    }
    html.push_str("</tbody></table>");

    // Table of contents with nested lists.
    html.push_str("<div class=\"toc c6\"><p class=\"toc-title\">Contents</p><ul>");
    for s in 0..12 {
        html.push_str(&format!(
            "<li class=\"c{}\"><a href=\"#s{s}\">Chapter {s}</a><ul>",
            s % 30
        ));
        for sub in 0..3 {
            html.push_str(&format!("<li><a href=\"#s{s}-{sub}\">Part {sub}</a></li>"));
        }
        html.push_str("</ul></li>");
    }
    html.push_str("</ul></div>");

    // Article sections.
    for section in 0..SECTIONS {
        let main_class = section % 120;
        html.push_str(&format!(
            "<div class=\"section s{section} c{main_class}\" data-kind=\"k{}\">",
            section % 50
        ));
        html.push_str(&format!(
            "<h2 class=\"c{}\">Chapter {section}</h2>",
            main_class % 80
        ));
        html.push_str("<div class=\"section-inner\">");
        for para in 0..3 {
            html.push_str(&format!("<p class=\"c{}\">", (section * 3 + para) % 120));
            // Lead text.
            html.push_str(&sentence(&mut rng));
            html.push(' ');
            // Inline elements with classes, a link and emphasis.
            let c = (section * 7 + para) % 120;
            html.push_str(&format!("<span class=\"c{c}\">{}</span> ", rng.pick(WORDS)));
            html.push_str(&format!(
                "<a href=\"/wiki/Article_{}\">link text {}</a> ",
                (section * 3 + para) % 400,
                (section * 3 + para) % 400
            ));
            html.push_str(&sentence(&mut rng));
            html.push(' ');
            html.push_str(&format!(
                "<em class=\"d{}\">{}</em> ",
                (section + para) % 80,
                rng.pick(WORDS)
            ));
            html.push_str(&format!(
                "<span class=\"c{}\"><b>{}</b> {}</span>",
                c,
                rng.pick(WORDS),
                sentence(&mut rng)
            ));
            html.push_str("</p>");
        }
        // Nested blockquote / list every few sections.
        if section % 3 == 0 {
            html.push_str(&format!(
                "<blockquote class=\"c{}\"><p>{}</p></blockquote>",
                section % 40,
                sentence(&mut rng)
            ));
        }
        if section % 4 == 0 {
            html.push_str("<ul class=\"facts\">");
            for item in 0..5 {
                html.push_str(&format!(
                    "<li class=\"c{}\">{} {}</li>",
                    (section + item) % 90,
                    sentence(&mut rng),
                    rng.pick(WORDS)
                ));
            }
            html.push_str("</ul>");
        }
        html.push_str("</div></div>");
    }

    html.push_str("</div><div class=\"footer c7\">");
    for _ in 0..4 {
        html.push_str(&sentence(&mut rng));
        html.push(' ');
    }
    html.push_str("</div></body></html>");

    Fixture { html, rule_count }
}

/// Author stylesheet at MediaWiki scale: base rules plus
/// generated class, descendant, tag-class, attribute and
/// pseudo-class rules (most matching nothing on most nodes,
/// as in a real article stylesheet), `@media` blocks and one
/// `@layer`. The count is reported by the harness.
fn generate_css(rule_count: &mut usize) -> String {
    let mut css = String::with_capacity(96 * 1024);
    let mut rule = |css: &mut String, text: &str| {
        css.push_str(text);
        css.push('\n');
        *rule_count += 1;
    };

    rule(
        &mut css,
        ":root { --ink: #202122; --accent: #3366cc; --gap: 8px; --rule-color: #a2a9b1; }",
    );
    rule(
        &mut css,
        "body { color: var(--ink); font-size: 16px; line-height: 1.5; margin: 0px; }",
    );
    rule(&mut css, "p { margin-top: 8px; margin-bottom: 8px; }");
    rule(&mut css, "a { color: var(--accent); }");
    rule(
        &mut css,
        "h1 { font-size: 28px; margin-top: 16px; margin-bottom: 8px; }",
    );
    rule(
        &mut css,
        "h2 { font-size: 22px; margin-top: 24px; margin-bottom: 8px; border-bottom-width: 1px; }",
    );
    rule(
        &mut css,
        ".article { width: 960px; margin-left: auto; margin-right: auto; padding: 16px; }",
    );
    rule(
        &mut css,
        ".site-header { background-color: #f8f9fa; padding: 8px; }",
    );
    rule(&mut css, ".toolbar { display: flex; }");
    rule(
        &mut css,
        ".tool { padding: 6px; margin-right: 4px; background-color: #eaecf0; }",
    );
    rule(
        &mut css,
        ".infobox { float: right; margin-left: 16px; margin-bottom: 8px; border-width: 1px; }",
    );
    rule(&mut css, ".infobox th { text-align: left; padding: 4px; }");
    rule(&mut css, ".infobox td { padding: 4px; }");
    rule(
        &mut css,
        ".toc { border-width: 1px; padding: 8px; margin-bottom: 16px; }",
    );
    rule(
        &mut css,
        ".nav-list li { display: inline-block; margin-right: 8px; }",
    );
    rule(&mut css, ".section { margin-bottom: 12px; }");
    rule(
        &mut css,
        "blockquote { margin-left: 32px; margin-right: 32px; }",
    );
    rule(&mut css, "ul { margin-top: 4px; margin-bottom: 8px; }");
    rule(&mut css, "li { margin-bottom: 2px; }");

    // Generated single-class rules (declarations rotate through
    // properties layout consumes).
    let class_decls = [
        "color: #202122;",
        "margin-top: 4px; margin-bottom: 4px;",
        "padding-left: 4px;",
        "font-size: 15px;",
        "line-height: 1.4;",
        "background-color: #f8f9fa;",
        "border-top-width: 1px;",
        "margin-left: 8px;",
    ];
    for i in 0..700 {
        let decl = class_decls[i % class_decls.len()];
        rule(&mut css, &format!(".c{i} {{ {decl} }}"));
    }
    // Descendant rules over a second class family.
    for i in 0..400 {
        let decl = class_decls[(i * 3) % class_decls.len()];
        rule(&mut css, &format!("div .d{i} {{ {decl} }}"));
    }
    // Tag-plus-class rules.
    let tags = ["p", "div", "span", "a", "li"];
    for i in 0..300 {
        let decl = class_decls[(i * 5) % class_decls.len()];
        rule(
            &mut css,
            &format!("{}.c{} {{ {decl} }}", tags[i % tags.len()], i % 700),
        );
    }
    // Article-scoped descendant rules.
    for i in 0..200 {
        let decl = class_decls[(i * 7) % class_decls.len()];
        rule(&mut css, &format!(".article .c{} p {{ {decl} }}", i % 700));
    }
    // Attribute rules.
    rule(&mut css, "a[href^=\"/wiki/\"] { color: #3366cc; }");
    for j in 0..50 {
        rule(
            &mut css,
            &format!("div[data-kind=\"k{j}\"] {{ margin-bottom: 12px; }}"),
        );
    }
    // Structural and negated pseudo-class rules.
    rule(&mut css, "li:first-child { margin-top: 4px; }");
    rule(&mut css, "p:nth-child(2n) { margin-top: 6px; }");
    rule(&mut css, ".section:not(.s0) { padding-top: 2px; }");
    rule(&mut css, ":is(.c1, .c2, .c3) { line-height: 1.45; }");
    rule(&mut css, "div:not(.infobox) p { margin-bottom: 6px; }");
    for i in 0..40 {
        rule(
            &mut css,
            &format!(
                "p:nth-child({}n) {{ margin-bottom: {}px; }}",
                (i % 4) + 1,
                (i % 5) + 2
            ),
        );
    }
    // Conditional blocks: the wide-screen block applies at the
    // harness viewport; the print block must not.
    css.push_str("@media (min-width: 720px) {\n");
    for i in 0..100 {
        rule(&mut css, &format!(".c{i} {{ margin-top: 5px; }}"));
    }
    css.push_str("}\n@media print {\n");
    for i in 0..20 {
        rule(&mut css, &format!(".c{i} {{ color: #000000; }}"));
    }
    css.push_str("}\n@layer base {\n");
    rule(&mut css, "p { line-height: 1.5; }");
    rule(&mut css, ".c0 { color: #202122; }");
    css.push_str("}\n");

    css
}
