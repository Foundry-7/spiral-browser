//! Software rasteriser for the Spiral Browser display list.
//!
//! Phase 1 software path. Takes a `DisplayList` (whose `RenderOp`s are nested
//! `Clip`/`Transform` scopes) and produces an RGBA8 framebuffer ready for PNG
//! export or upload to a GPU texture.
//!
//! Vello is wired in the manifest but not used in Phase 1 — it requires a GPU
//! surface and a window, neither of which exist in headless tests.

use thiserror::Error;

use spiral_gyre::measure::CHAR_WIDTH_EM;
use spiral_gyre::text::east_asian_width_units;
use spiral_paint::{Color, DisplayList, RenderOp};

use crate::font;

#[derive(Debug, Error)]
pub enum RenderError {
    #[error("width and height must be > 0 (got {width}x{height})")]
    InvalidSize { width: u32, height: u32 },
    #[error("layer stack underflow (PopLayer without PushLayer)")]
    LayerUnderflow,
    #[error("pixel buffer length {actual} does not match {width}x{height}")]
    PixelBufferSize {
        width: u32,
        height: u32,
        actual: usize,
    },
}

/// 32-bit RGBA8 pixel.
pub type Rgba = [u8; 4];

/// 2D affine transform as a 3x3 matrix stored in row-major order:
/// `[a, b, c, d, e, f]` represents
/// `x' = a*x + c*y + e`, `y' = b*x + d*y + f`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Transform {
    pub a: f32,
    pub b: f32,
    pub c: f32,
    pub d: f32,
    pub e: f32,
    pub f: f32,
}

impl Transform {
    pub const IDENTITY: Self = Self {
        a: 1.0,
        b: 0.0,
        c: 0.0,
        d: 1.0,
        e: 0.0,
        f: 0.0,
    };

    #[inline]
    pub const fn translate(tx: f32, ty: f32) -> Self {
        Self {
            a: 1.0,
            b: 0.0,
            c: 0.0,
            d: 1.0,
            e: tx,
            f: ty,
        }
    }

    /// Map a point through the transform.
    #[inline]
    pub fn apply(&self, x: f32, y: f32) -> (f32, f32) {
        (
            self.a * x + self.c * y + self.e,
            self.b * x + self.d * y + self.f,
        )
    }
}

impl Default for Transform {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl From<Transform> for [f32; 6] {
    fn from(t: Transform) -> Self {
        [t.a, t.b, t.c, t.d, t.e, t.f]
    }
}

impl From<[f32; 6]> for Transform {
    fn from(m: [f32; 6]) -> Self {
        Self {
            a: m[0],
            b: m[1],
            c: m[2],
            d: m[3],
            e: m[4],
            f: m[5],
        }
    }
}

fn compose(outer: Transform, inner: Transform) -> Transform {
    Transform {
        a: outer.a * inner.a + outer.c * inner.b,
        b: outer.b * inner.a + outer.d * inner.b,
        c: outer.a * inner.c + outer.c * inner.d,
        d: outer.b * inner.c + outer.d * inner.d,
        e: outer.a * inner.e + outer.c * inner.f + outer.e,
        f: outer.b * inner.e + outer.d * inner.f + outer.f,
    }
}

fn color_to_rgba(c: Color) -> Rgba {
    let a = c.a.clamp(0.0, 1.0);
    [c.r, c.g, c.b, (a * 255.0).round().clamp(0.0, 255.0) as u8]
}

fn blend_pixel(dst: Rgba, src: Rgba) -> Rgba {
    let sa = src[3] as f32 / 255.0;
    let inv = 1.0 - sa;
    [
        ((src[0] as f32) * sa + (dst[0] as f32) * inv) as u8,
        ((src[1] as f32) * sa + (dst[1] as f32) * inv) as u8,
        ((src[2] as f32) * sa + (dst[2] as f32) * inv) as u8,
        ((src[3] as f32) * sa + (dst[3] as f32) * inv) as u8,
    ]
}

/// Framebuffer-backed software renderer.
pub struct SoftwareRenderer {
    width: u32,
    height: u32,
    /// Pixels in row-major top-down order, RGBA8.
    pixels: Vec<Rgba>,
    /// Saved layers pushed by `PushLayer` (with their effective opacity).
    layer_stack: Vec<(Vec<Rgba>, f32)>,
}

impl SoftwareRenderer {
    /// Allocate a framebuffer cleared to `bg`.
    pub fn new(width: u32, height: u32, bg: Rgba) -> Result<Self, RenderError> {
        if width == 0 || height == 0 {
            return Err(RenderError::InvalidSize { width, height });
        }
        let pixels = vec![bg; (width as usize) * (height as usize)];
        Ok(Self {
            width,
            height,
            pixels,
            layer_stack: Vec::new(),
        })
    }

    /// Adopt an existing pixel buffer as the framebuffer,
    /// validating its length against the dimensions.
    /// Used by the tile cache to hand back a composited
    /// frame.
    pub fn from_pixels(width: u32, height: u32, pixels: Vec<Rgba>) -> Result<Self, RenderError> {
        if width == 0 || height == 0 {
            return Err(RenderError::InvalidSize { width, height });
        }
        let expected =
            (width as usize)
                .checked_mul(height as usize)
                .ok_or(RenderError::PixelBufferSize {
                    width,
                    height,
                    actual: pixels.len(),
                })?;
        if pixels.len() != expected {
            return Err(RenderError::PixelBufferSize {
                width,
                height,
                actual: pixels.len(),
            });
        }
        Ok(Self {
            width,
            height,
            pixels,
            layer_stack: Vec::new(),
        })
    }

    #[inline]
    #[must_use]
    pub fn width(&self) -> u32 {
        self.width
    }

    #[inline]
    #[must_use]
    pub fn height(&self) -> u32 {
        self.height
    }

    /// Borrow the final pixel buffer.
    #[must_use]
    pub fn pixels(&self) -> &[Rgba] {
        &self.pixels
    }

    /// Take ownership of the pixel buffer.
    #[must_use]
    pub fn into_pixels(self) -> Vec<Rgba> {
        self.pixels
    }

    /// Reset to a solid colour, discarding any saved layers.
    pub fn clear(&mut self, bg: Rgba) {
        self.pixels.fill(bg);
        self.layer_stack.clear();
    }

    /// Walk the display list and execute each op in order.
    ///
    /// `Clip`/`Transform`/`PushLayer` introduce scopes; their inner `ops` are
    /// walked with the corresponding state applied. `PopLayer` is ignored
    /// here — scoping is handled by the tree walk.
    pub fn draw(&mut self, list: &DisplayList) -> Result<(), RenderError> {
        self.walk(&list.ops, Transform::IDENTITY, None)
    }

    fn walk(
        &mut self,
        ops: &[RenderOp],
        parent_xform: Transform,
        parent_clip: Option<(i32, i32, i32, i32)>,
    ) -> Result<(), RenderError> {
        for op in ops {
            match op {
                RenderOp::FillRect {
                    x,
                    y,
                    width,
                    height,
                    color,
                } => {
                    self.draw_fill(*x, *y, *width, *height, *color, parent_xform, parent_clip);
                }
                RenderOp::StrokeRect {
                    x,
                    y,
                    width,
                    height,
                    color,
                    stroke_width,
                } => {
                    self.draw_stroke(
                        *x,
                        *y,
                        *width,
                        *height,
                        *color,
                        *stroke_width,
                        parent_xform,
                        parent_clip,
                    );
                }
                RenderOp::DrawText {
                    x,
                    y,
                    text,
                    font_size,
                    color,
                } => {
                    self.draw_text(*x, *y, text, *font_size, *color, parent_xform, parent_clip);
                }
                RenderOp::DrawImage {
                    x,
                    y,
                    width,
                    height,
                    data,
                    img_width,
                    img_height,
                } => {
                    self.draw_image(
                        *x,
                        *y,
                        *width,
                        *height,
                        data,
                        *img_width,
                        *img_height,
                        parent_xform,
                        parent_clip,
                    );
                }
                RenderOp::Clip {
                    x,
                    y,
                    width,
                    height,
                    ops: inner,
                } => {
                    let (cx0, cy0) = parent_xform.apply(*x, *y);
                    let (cx1, cy1) = parent_xform.apply(x + width, y + height);
                    let lo_x = cx0.min(cx1).max(0.0) as i32;
                    let lo_y = cy0.min(cy1).max(0.0) as i32;
                    let hi_x = cx0.max(cx1).min(self.width as f32).ceil() as i32;
                    let hi_y = cy0.max(cy1).min(self.height as f32).ceil() as i32;
                    let new_clip = (lo_x, lo_y, hi_x, hi_y);
                    let combined = match parent_clip {
                        Some(prev) => intersect_clip(prev, new_clip),
                        None => new_clip,
                    };
                    self.walk(inner, parent_xform, Some(combined))?;
                }
                RenderOp::Transform { matrix, ops: inner } => {
                    let inner_xform: Transform = (*matrix).into();
                    let next = compose(parent_xform, inner_xform);
                    self.walk(inner, next, parent_clip)?;
                }
                RenderOp::PushLayer { opacity } => {
                    self.layer_stack.push((self.pixels.clone(), *opacity));
                }
                RenderOp::PopLayer => {
                    let (layer, opacity) =
                        self.layer_stack.pop().ok_or(RenderError::LayerUnderflow)?;
                    self.composite_layer(&layer, opacity);
                }
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_fill(
        &mut self,
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        color: Color,
        xform: Transform,
        clip: Option<(i32, i32, i32, i32)>,
    ) {
        let rgba = color_to_rgba(color);
        let (x0, y0) = xform.apply(x, y);
        let (x1, y1) = xform.apply(x + width, y + height);
        self.fill_rect(x0, y0, x1, y1, rgba, clip);
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_stroke(
        &mut self,
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        color: Color,
        stroke_width: f32,
        xform: Transform,
        clip: Option<(i32, i32, i32, i32)>,
    ) {
        let rgba = color_to_rgba(color);
        let (x0, y0) = xform.apply(x, y);
        let (x1, y1) = xform.apply(x + width, y + height);
        let sx = if xform.a.is_finite() && xform.a > 0.0 {
            xform.a
        } else {
            1.0
        };
        self.stroke_rect(x0, y0, x1, y1, rgba, stroke_width * sx, clip);
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_text(
        &mut self,
        x: f32,
        y: f32,
        text: &str,
        font_size: f32,
        color: Color,
        xform: Transform,
        clip: Option<(i32, i32, i32, i32)>,
    ) {
        if text.is_empty() {
            return;
        }
        let rgba = color_to_rgba(color);
        let (tx, ty) = xform.apply(x, y);
        // One cell is as wide as layout measures a column; the glyph
        // keeps its proportions and is centred in the font size.
        // A scaled transform (HiDPI painting, M3-53) scales the
        // column metrics with it — assuming the uniform-scale
        // matrices the slice path builds; rotated transforms
        // keep the pre-existing translation-only approximation.
        let sx = if xform.a.is_finite() && xform.a > 0.0 {
            xform.a
        } else {
            1.0
        };
        let sy = if xform.d.is_finite() && xform.d > 0.0 {
            xform.d
        } else {
            1.0
        };
        let column = font_size * sx * CHAR_WIDTH_EM;
        let scale = (column / font::GLYPH_ADVANCE as f32).max(0.1);
        let top = ty + (font_size * sy - font::GLYPH_HEIGHT as f32 * scale) / 2.0;
        let mut columns = 0;
        for ch in text.chars() {
            let cx = tx + columns as f32 * column;
            self.blit_glyph(cx, top, scale, &font::glyph_for_char(ch), rgba, clip);
            columns += east_asian_width_units(ch);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_image(
        &mut self,
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        data: &[u8],
        img_width: u32,
        img_height: u32,
        xform: Transform,
        clip: Option<(i32, i32, i32, i32)>,
    ) {
        if img_width == 0 || img_height == 0 || data.is_empty() {
            return;
        }

        let (x0, y0) = xform.apply(x, y);
        let (x1, y1) = xform.apply(x + width, y + height);

        let lo_x = x0.min(x1).max(0.0) as i32;
        let lo_y = y0.min(y1).max(0.0) as i32;
        let hi_x = x0.max(x1).min(self.width as f32).ceil() as i32;
        let hi_y = y0.max(y1).min(self.height as f32).ceil() as i32;
        let (lo_x, lo_y, hi_x, hi_y) = apply_clip(lo_x, lo_y, hi_x, hi_y, clip);
        if hi_x <= lo_x || hi_y <= lo_y {
            return;
        }

        let w_f = img_width as f32;
        let h_f = img_height as f32;
        let dest_w = x1 - x0;
        let dest_h = y1 - y0;

        let scale_x = if dest_w > 0.0 { w_f / dest_w } else { 0.0 };
        let scale_y = if dest_h > 0.0 { h_f / dest_h } else { 0.0 };

        let get_pixel = |px: usize, py: usize| -> Rgba {
            let idx = (py * img_width as usize + px) * 4;
            if idx + 3 < data.len() {
                [data[idx], data[idx + 1], data[idx + 2], data[idx + 3]]
            } else {
                [0, 0, 0, 0]
            }
        };

        for yy in lo_y..hi_y {
            let row_start = (yy as u32 * self.width) as usize;
            let src_y = (yy as f32 - y0) * scale_y;

            for xx in lo_x..hi_x {
                let src_x = (xx as f32 - x0) * scale_x;

                let x_floor = src_x.floor();
                let y_floor = src_y.floor();

                let px = x_floor as i32;
                let py = y_floor as i32;

                let fx = src_x - x_floor;
                let fy = src_y - y_floor;

                let px0 = px.clamp(0, img_width as i32 - 1) as usize;
                let px1 = (px + 1).clamp(0, img_width as i32 - 1) as usize;
                let py0 = py.clamp(0, img_height as i32 - 1) as usize;
                let py1 = (py + 1).clamp(0, img_height as i32 - 1) as usize;

                let w00 = (1.0 - fx) * (1.0 - fy);
                let w10 = fx * (1.0 - fy);
                let w01 = (1.0 - fx) * fy;
                let w11 = fx * fy;

                let c00 = get_pixel(px0, py0);
                let c10 = get_pixel(px1, py0);
                let c01 = get_pixel(px0, py1);
                let c11 = get_pixel(px1, py1);

                let r = (c00[0] as f32 * w00
                    + c10[0] as f32 * w10
                    + c01[0] as f32 * w01
                    + c11[0] as f32 * w11)
                    .round()
                    .clamp(0.0, 255.0) as u8;
                let g = (c00[1] as f32 * w00
                    + c10[1] as f32 * w10
                    + c01[1] as f32 * w01
                    + c11[1] as f32 * w11)
                    .round()
                    .clamp(0.0, 255.0) as u8;
                let b = (c00[2] as f32 * w00
                    + c10[2] as f32 * w10
                    + c01[2] as f32 * w01
                    + c11[2] as f32 * w11)
                    .round()
                    .clamp(0.0, 255.0) as u8;
                let a = (c00[3] as f32 * w00
                    + c10[3] as f32 * w10
                    + c01[3] as f32 * w01
                    + c11[3] as f32 * w11)
                    .round()
                    .clamp(0.0, 255.0) as u8;

                let idx = row_start + xx as usize;
                self.pixels[idx] = blend_pixel(self.pixels[idx], [r, g, b, a]);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn fill_rect(
        &mut self,
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        color: Rgba,
        clip: Option<(i32, i32, i32, i32)>,
    ) {
        let lo_x = x0.min(x1).max(0.0) as i32;
        let lo_y = y0.min(y1).max(0.0) as i32;
        let hi_x = x0.max(x1).min(self.width as f32).ceil() as i32;
        let hi_y = y0.max(y1).min(self.height as f32).ceil() as i32;
        let (lo_x, lo_y, hi_x, hi_y) = apply_clip(lo_x, lo_y, hi_x, hi_y, clip);
        if hi_x <= lo_x || hi_y <= lo_y {
            return;
        }
        for yy in lo_y..hi_y {
            let row_start = (yy as u32 * self.width) as usize;
            for xx in lo_x..hi_x {
                let idx = row_start + xx as usize;
                self.pixels[idx] = blend_pixel(self.pixels[idx], color);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn stroke_rect(
        &mut self,
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        color: Rgba,
        stroke_width: f32,
        clip: Option<(i32, i32, i32, i32)>,
    ) {
        let w = stroke_width.max(1.0);
        let half = w * 0.5;
        self.fill_rect(x0 - half, y0 - half, x1 + half, y0 + half, color, clip);
        self.fill_rect(x0 - half, y1 - half, x1 + half, y1 + half, color, clip);
        self.fill_rect(x0 - half, y0, x0 + half, y1, color, clip);
        self.fill_rect(x1 - half, y0, x1 + half, y1, color, clip);
    }

    fn blit_glyph(
        &mut self,
        x: f32,
        y: f32,
        scale: f32,
        glyph: &font::Glyph,
        color: Rgba,
        clip: Option<(i32, i32, i32, i32)>,
    ) {
        let gw = (font::GLYPH_WIDTH as f32 * scale).ceil() as i32;
        let gh = (font::GLYPH_HEIGHT as f32 * scale).ceil() as i32;
        // Floor, not truncation: `as i32` rounds toward
        // zero, which is not translation-invariant for
        // negative coordinates — a glyph at x=251.4 in
        // the full frame and x=-4.6 in tile space must
        // land on relative pixels differing by exactly
        // the tile origin (M2-14 tile cache).
        let base_x = x.floor() as i32;
        let base_y = y.floor() as i32;
        for py in 0..gh {
            let src_y = ((py as f32) / scale) as usize;
            if src_y >= font::GLYPH_HEIGHT as usize {
                continue;
            }
            for px in 0..gw {
                let src_x = ((px as f32) / scale) as usize;
                if src_x >= font::GLYPH_WIDTH as usize {
                    continue;
                }
                if (glyph[src_x] >> src_y) & 1 == 0 {
                    continue;
                }
                let dx = base_x + px;
                let dy = base_y + py;
                if dx < 0 || dy < 0 || dx >= self.width as i32 || dy >= self.height as i32 {
                    continue;
                }
                if let Some((lx, ly, hx, hy)) = clip {
                    if dx < lx || dy < ly || dx >= hx || dy >= hy {
                        continue;
                    }
                }
                let idx = (dy as u32 * self.width + dx as u32) as usize;
                self.pixels[idx] = blend_pixel(self.pixels[idx], color);
            }
        }
    }

    /// Composite the current framebuffer (top) over the saved `before`
    /// snapshot (bottom) at `opacity`, storing the result back into the
    /// framebuffer.
    ///
    /// `before` is what the buffer looked like when `PushLayer` was issued;
    /// `self.pixels` holds the modified state produced inside the layer
    /// scope. After this call the buffer holds `opacity * top + (1 - opacity) * bottom`.
    fn composite_layer(&mut self, before: &[Rgba], opacity: f32) {
        debug_assert_eq!(before.len(), self.pixels.len());
        let alpha = opacity.clamp(0.0, 1.0);
        let inv = 1.0 - alpha;
        for (dst, bottom) in self.pixels.iter_mut().zip(before.iter()) {
            // `dst` is the top of the composite, `bottom` is the destination.
            let top = *dst;
            let out_a = (top[3] as f32) * alpha + (bottom[3] as f32) * inv;
            *dst = [
                ((top[0] as f32) * alpha + (bottom[0] as f32) * inv) as u8,
                ((top[1] as f32) * alpha + (bottom[1] as f32) * inv) as u8,
                ((top[2] as f32) * alpha + (bottom[2] as f32) * inv) as u8,
                out_a as u8,
            ];
        }
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn intersect_clip(a: (i32, i32, i32, i32), b: (i32, i32, i32, i32)) -> (i32, i32, i32, i32) {
    (a.0.max(b.0), a.1.max(b.1), a.2.min(b.2), a.3.min(b.3))
}

fn apply_clip(
    lo_x: i32,
    lo_y: i32,
    hi_x: i32,
    hi_y: i32,
    clip: Option<(i32, i32, i32, i32)>,
) -> (i32, i32, i32, i32) {
    match clip {
        Some((cx0, cy0, cx1, cy1)) => (lo_x.max(cx0), lo_y.max(cy0), hi_x.min(cx1), hi_y.min(cy1)),
        None => (lo_x, lo_y, hi_x, hi_y),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use spiral_paint::{Color, DisplayList, RenderOp};

    fn solid_bg() -> Rgba {
        [0, 0, 0, 0]
    }

    fn opaque(r: u8, g: u8, b: u8) -> Color {
        Color { r, g, b, a: 1.0 }
    }

    #[test]
    fn rejects_zero_size() {
        assert!(matches!(
            SoftwareRenderer::new(0, 10, solid_bg()),
            Err(RenderError::InvalidSize { .. })
        ));
        assert!(matches!(
            SoftwareRenderer::new(10, 0, solid_bg()),
            Err(RenderError::InvalidSize { .. })
        ));
    }

    #[test]
    fn clear_resets_buffer() {
        let mut r = SoftwareRenderer::new(4, 4, [0, 0, 0, 255]).unwrap();
        r.fill_rect(0.0, 0.0, 4.0, 4.0, [255, 0, 0, 255], None);
        assert_eq!(r.pixels()[0], [255, 0, 0, 255]);
        r.clear([0, 0, 0, 255]);
        assert_eq!(r.pixels()[0], [0, 0, 0, 255]);
    }

    #[test]
    fn fill_rect_writes_pixels() {
        let mut r = SoftwareRenderer::new(8, 8, [0, 0, 0, 0]).unwrap();
        r.fill_rect(2.0, 2.0, 5.0, 5.0, [10, 20, 30, 255], None);
        assert_eq!(r.pixels()[2 * 8 + 2], [10, 20, 30, 255]);
        assert_eq!(r.pixels()[4 * 8 + 4], [10, 20, 30, 255]);
        assert_eq!(r.pixels()[0], [0, 0, 0, 0]);
    }

    #[test]
    fn draw_handles_nested_clip() {
        let mut r = SoftwareRenderer::new(10, 10, [0, 0, 0, 0]).unwrap();
        let mut list = DisplayList { ops: vec![] };
        list.ops.push(RenderOp::Clip {
            x: 2.0,
            y: 2.0,
            width: 4.0,
            height: 4.0,
            ops: vec![RenderOp::FillRect {
                x: 0.0,
                y: 0.0,
                width: 10.0,
                height: 10.0,
                color: opaque(255, 255, 255),
            }],
        });
        r.draw(&list).unwrap();
        assert_eq!(r.pixels()[0], [0, 0, 0, 0]);
        assert_eq!(r.pixels()[3 * 10 + 3], [255, 255, 255, 255]);
    }

    #[test]
    fn text_renders_glyphs() {
        let mut r = SoftwareRenderer::new(60, 20, [0, 0, 0, 0]).unwrap();
        let list = DisplayList {
            ops: vec![RenderOp::DrawText {
                x: 0.0,
                y: 0.0,
                text: "A".to_string(),
                font_size: 7.0,
                color: opaque(255, 255, 255),
            }],
        };
        r.draw(&list).unwrap();
        let drawn = r.pixels().iter().filter(|p| p[3] > 0).count();
        assert!(drawn > 0, "expected at least one drawn pixel, got 0");
    }

    /// Asymmetric letters come out upright, unmirrored and whole,
    /// at 1x (a 12px font) and enlarged.
    #[test]
    fn glyph_orientation() {
        let f = [
            "#####", "#....", "#....", "###..", "#....", "#....", "#....",
        ];
        let h = [
            "#....", "#....", "#.##.", "##..#", "#...#", "#...#", "#...#",
        ];
        for scale in [1usize, 3] {
            let mut r = SoftwareRenderer::new(40, 36, [0, 0, 0, 0]).unwrap();
            r.draw(&DisplayList {
                ops: vec![RenderOp::DrawText {
                    x: 0.0,
                    y: 0.0,
                    text: "Fh".to_string(),
                    font_size: (12 * scale) as f32,
                    color: opaque(255, 255, 255),
                }],
            })
            .unwrap();
            // The 7-pixel glyph is centred in the 12-pixel font size.
            let top = (2.5 * scale as f32) as usize;
            for (letter, left) in [(f, 0), (h, 6 * scale)] {
                let drawn: Vec<String> = (0..7 * scale)
                    .map(|y| {
                        (0..5 * scale)
                            .map(|x| match r.pixels()[(top + y) * 40 + left + x][3] {
                                0 => '.',
                                _ => '#',
                            })
                            .collect()
                    })
                    .collect();
                let expected: Vec<String> = letter
                    .iter()
                    .flat_map(|row| {
                        let wide = row.chars().flat_map(|c| [c].repeat(scale)).collect();
                        vec![wide; scale]
                    })
                    .collect();
                assert_eq!(drawn, expected, "scale {scale}");
            }
        }
    }

    /// A letter after others starts at the column layout gives it: two
    /// columns for a wide character, one for any other.
    #[test]
    fn letters_advance_by_layout_columns() {
        for text in ["  I", "\u{e9} I", "\u{6f22}I"] {
            let mut r = SoftwareRenderer::new(40, 16, [0, 0, 0, 0]).unwrap();
            r.draw(&DisplayList {
                ops: vec![RenderOp::DrawText {
                    x: 0.0,
                    y: 0.0,
                    text: text.to_string(),
                    font_size: 12.0,
                    color: opaque(255, 255, 255),
                }],
            })
            .unwrap();
            let drawn = (0..40).find(|x| (0..16).any(|y| r.pixels()[y * 40 + x][3] > 0));
            // Two 6px columns, then the blank left edge of "I".
            assert_eq!(drawn, Some(13), "{text:?}");
        }
    }

    #[test]
    fn layer_underflow_is_an_error() {
        let mut r = SoftwareRenderer::new(4, 4, [0, 0, 0, 255]).unwrap();
        let list = DisplayList {
            ops: vec![RenderOp::PopLayer],
        };
        assert!(matches!(r.draw(&list), Err(RenderError::LayerUnderflow)));
    }

    #[test]
    fn transform_translates_origin() {
        let mut r = SoftwareRenderer::new(8, 8, [0, 0, 0, 0]).unwrap();
        let list = DisplayList {
            ops: vec![RenderOp::Transform {
                matrix: Transform::translate(2.0, 3.0).into(),
                ops: vec![RenderOp::FillRect {
                    x: 0.0,
                    y: 0.0,
                    width: 1.0,
                    height: 1.0,
                    color: opaque(255, 0, 0),
                }],
            }],
        };
        r.draw(&list).unwrap();
        assert_eq!(r.pixels()[3 * 8 + 2], [255, 0, 0, 255]);
    }

    #[test]
    fn push_pop_layer_round_trips_buffer() {
        let mut r = SoftwareRenderer::new(2, 2, [10, 20, 30, 255]).unwrap();
        let list = DisplayList {
            ops: vec![
                RenderOp::PushLayer { opacity: 1.0 },
                RenderOp::FillRect {
                    x: 0.0,
                    y: 0.0,
                    width: 2.0,
                    height: 2.0,
                    color: opaque(200, 100, 50),
                },
                RenderOp::PopLayer,
            ],
        };
        r.draw(&list).unwrap();
        // After pop, the layer is composited back at full opacity.
        assert_eq!(r.pixels()[0], [200, 100, 50, 255]);
    }

    #[test]
    fn from_pixels_validates_buffer() {
        let r = SoftwareRenderer::from_pixels(2, 2, vec![[1, 2, 3, 255]; 4]).unwrap();
        assert_eq!(r.pixels().len(), 4);
        assert!(matches!(
            SoftwareRenderer::from_pixels(2, 2, vec![[0, 0, 0, 255]; 3]),
            Err(RenderError::PixelBufferSize { .. })
        ));
        assert!(matches!(
            SoftwareRenderer::from_pixels(0, 2, Vec::new()),
            Err(RenderError::InvalidSize { .. })
        ));
    }
}
