//! Text is drawn where layout put it (M3-39).

use spiral_dom::{Dom, Node};
use spiral_gyre::{LayoutEngine, LayoutNode, Stylesheet};
use spiral_paint::PaintEngine;
use spiral_render::SoftwareRenderer;

const WIDTH: u32 = 400;
const HEIGHT: u32 = 600;

/// The box of every pixel `node` draws, as (left, top, right, bottom).
fn ink(dom: &Dom, node: &LayoutNode, sheet: &Stylesheet) -> (u32, u32, u32, u32) {
    let list = PaintEngine::new().paint(dom, node, sheet).unwrap();
    let mut renderer = SoftwareRenderer::new(WIDTH, HEIGHT, [0; 4]).unwrap();
    renderer.draw(&list).unwrap();
    let drawn = renderer.pixels().iter().enumerate();
    drawn.filter(|(_, pixel)| pixel[3] > 0).fold(
        (u32::MAX, u32::MAX, 0, 0),
        |(left, top, right, bottom), (index, _)| {
            let (x, y) = (index as u32 % WIDTH, index as u32 / WIDTH);
            (left.min(x), top.min(y), right.max(x + 1), bottom.max(y + 1))
        },
    )
}

fn check(dom: &Dom, node: &LayoutNode, sheet: &Stylesheet, seen: &mut Vec<String>) {
    if let Some(Node::Text(text)) = dom.get_node(node.node_id) {
        let text = text.content.trim();
        if !text.is_empty() {
            let area = &node.box_model.content;
            let (left, top, right, bottom) = ink(dom, node, sheet);
            assert!(
                left as f32 >= area.x.floor()
                    && top as f32 >= area.y.floor()
                    && right as f32 <= (area.x + area.width).ceil()
                    && bottom as f32 <= (area.y + area.height).ceil(),
                "{text:?} drew {left},{top} to {right},{bottom} outside {area:?}"
            );
            // It fills its box too, rather than being drawn small.
            assert!(
                (right - left) as f32 >= area.width * 0.85
                    && (bottom - top) as f32 >= area.height * 0.4,
                "{text:?} drew {left},{top} to {right},{bottom}, small for {area:?}"
            );
            seen.push(text.to_string());
        }
    }
    for child in &node.children {
        check(dom, child, sheet, seen);
    }
}

#[test]
fn drawn_text_fits_layout() {
    // `margin: 0` on body keeps this test about drawn
    // text fitting layout, not the UA body margin (M3-41).
    let html = "<html><body style=\"margin: 0\">\
        <h1>Heading</h1><p>beside it</p>\
        <div>A paragraph\n   long enough to wrap over several lines, with a well-known \
        hyphen, so that every line has to be drawn where layout broke it.</div>\
        <div class=big>Inherits <b>its size</b></div>\
        <div class=mid>centred</div>\
        <div class=just>These words are spread out to fill every line but the very last \
        one of the paragraph.</div>\
        <div class=flex>a flex item that is also long enough to need another line</div>\
        <div>caf\u{e9} na\u{ef}ve r\u{e9}sum\u{e9}</div>\
        <div>wide \u{6f22}\u{5b57} text</div>\
        </body></html>";
    let sheet = spiral_fmt::parse_css(
        "div { display: block; } .big { font-size: 28px; } .mid { text-align: center; } \
         .just { text-align: justify; } .flex { display: flex; }",
    )
    .unwrap();
    let dom = spiral_fmt::parse_html(html).unwrap();
    let layout = LayoutEngine::new(WIDTH as f32, HEIGHT as f32)
        .layout(&dom, &sheet)
        .unwrap();
    let mut seen = Vec::new();
    check(&dom, &layout, &sheet, &mut seen);
    assert_eq!(seen.len(), 10, "{seen:?}");
}
