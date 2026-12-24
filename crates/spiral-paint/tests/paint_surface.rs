//! Integration tests for the `spiral-paint` public surface.
//!
//! Exercises the M2-14 Dom-aware paint entry point: a laid-out
//! text node plus its styled ancestor produce background and
//! text ops in a retained display list.

use spiral_dom::Dom;
use spiral_gyre::{BoxModel, LayoutDimensions, LayoutNode, Stylesheet, TextLine};
use spiral_paint::{DisplayList, PaintEngine, PaintRect, RenderOp};

#[test]
fn paint_surface_wiring() {
    let mut dom = Dom::new();
    let root = dom.root;
    let div = dom.create_element("div");
    dom.append_child(root, div).expect("append div");
    dom.set_attribute(div, "style", "background-color: #ff0000")
        .expect("set style");
    let text = dom.create_text("Painted");
    dom.append_child(div, text).expect("append text");

    let box_model = |x: f32, y: f32, width: f32, height: f32| BoxModel {
        content: LayoutDimensions {
            x,
            y,
            width,
            height,
        },
        ..BoxModel::default()
    };
    let layout = LayoutNode {
        node_id: root,
        box_model: BoxModel::default(),
        children: vec![LayoutNode {
            node_id: div,
            box_model: box_model(0.0, 0.0, 100.0, 20.0),
            children: vec![LayoutNode {
                node_id: text,
                box_model: box_model(0.0, 0.0, 60.0, 16.0),
                children: Vec::new(),
                lines: vec![TextLine {
                    x: 0.0,
                    y: 0.0,
                    font_size: 16.0,
                    font: spiral_gyre::TextFont::default(),
                    text: "Painted".to_string(),
                }],
            }],
            lines: Vec::new(),
        }],
        lines: Vec::new(),
    };

    let stylesheet = Stylesheet { rules: Vec::new() };
    let list = PaintEngine::new()
        .paint(&dom, &layout, &stylesheet)
        .expect("paint");
    assert!(matches!(
        &list.ops[0],
        RenderOp::FillRect { color, .. } if color.r == 255 && color.g == 0 && color.b == 0
    ));
    assert!(list.ops.iter().any(|op| matches!(
        op,
        RenderOp::DrawText { text, .. } if text == "Painted"
    )));
    // Text bounds are conservative estimates (see
    // `RenderOp::bounds`), so the union can exceed the
    // div's box on every side (left-bearing slack puts
    // the text left edge at −1.25em × 16px = −20);
    // coverage is what matters.
    let bounds: PaintRect = list.bounds().expect("painted bounds");
    assert_eq!(bounds.x, -20.0);
    assert!(bounds.width >= 100.0, "bounds {bounds:?}");

    // The retained-list value constructors stay usable.
    let manual = DisplayList {
        ops: vec![RenderOp::PopLayer],
    };
    assert!(!manual.is_empty());
}
