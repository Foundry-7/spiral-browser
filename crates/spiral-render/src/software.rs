//! Software rasteriser for the Spiral Browser display list.
//!
//! Phase 1 software path. Takes a `DisplayList` (whose `RenderOp`s are nested
//! `Clip`/`Transform` scopes) and produces an RGBA8 framebuffer ready for PNG
//! export or upload to a GPU texture.
//!
//! Vello is wired in the manifest but not used in Phase 1 — it requires a GPU
//! surface and a window, neither of which exist in headless tests.

use thiserror::Error;

use spiral_gyre::TextFont;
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

/// (ascent, descent) in pixels of the faces that shape a
/// run: the maximum extents over the faces the run's
/// glyphs actually shaped with (M3-69 review fix), so a
/// `unicode-range`-gated web face that shaped nothing
/// never sets the baseline. `0.8em/0.2em` when the run
/// shapes no glyphs or a face will not parse (dead guard —
/// bundled and registered faces always parse).
fn run_extents_px(
    faces: &[spiral_gyre::fonts::FaceRef],
    glyphs: &[spiral_gyre::text::ShapedGlyph],
    text_font: TextFont,
    px_size: f32,
) -> (f32, f32) {
    use skrifa::{instance::LocationRef, MetadataProvider};
    let mut used: Vec<usize> = Vec::new();
    for glyph in glyphs {
        if !used.contains(&glyph.font_index) {
            used.push(glyph.font_index);
        }
    }
    let (mut ascent, mut descent) = (0.0f32, 0.0f32);
    for index in used {
        let face = faces[index.min(faces.len().saturating_sub(1))].as_slice();
        if let Ok(font) = skrifa::FontRef::new(face) {
            let metrics =
                font.metrics(skrifa::instance::Size::new(px_size), LocationRef::default());
            ascent = ascent.max(metrics.ascent);
            descent = descent.max(metrics.descent.abs());
        }
    }
    if ascent > 0.0 || descent > 0.0 {
        (ascent, descent)
    } else {
        let (a, d) = spiral_gyre::fonts::ascent_descent_em(text_font);
        (a * px_size, d * px_size)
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
    /// Rasterised outline glyphs by (face bytes identity,
    /// glyph id, pixel size bits) (M3-57): repeated letters
    /// in one frame rasterise once.
    glyph_cache: std::collections::HashMap<(usize, usize, u32, u32), font::OutlineGlyphBitmap>,
    /// Total coverage bytes held in `glyph_cache`, bounded
    /// by [`GLYPH_CACHE_MAX_BYTES`] (page-controlled sizes
    /// must not grow it without bound; round 2).
    glyph_cache_bytes: usize,
}

/// Byte budget for the outline glyph cache.
pub const GLYPH_CACHE_MAX_BYTES: usize = 8 * 1024 * 1024;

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
            glyph_cache: std::collections::HashMap::new(),
            glyph_cache_bytes: 0,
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
            glyph_cache: std::collections::HashMap::new(),
            glyph_cache_bytes: 0,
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
                    font: text_font,
                    color,
                } => {
                    self.draw_text(
                        *x,
                        *y,
                        text,
                        *font_size,
                        *text_font,
                        *color,
                        parent_xform,
                        parent_clip,
                    );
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
        text_font: TextFont,
        color: Color,
        xform: Transform,
        clip: Option<(i32, i32, i32, i32)>,
    ) {
        if text.is_empty() {
            return;
        }
        let rgba = color_to_rgba(color);
        let (tx, ty) = xform.apply(x, y);
        // Outline text (M3-57): shape the run over the
        // bundled fallback faces and draw each glyph's
        // outline from the face that shaped it, advancing
        // by the shaped advances layout measured. A scaled
        // transform (HiDPI painting, M3-53) scales the em
        // with it — assuming the uniform-scale matrices the
        // slice path builds; rotated transforms keep the
        // pre-existing translation-only approximation.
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
        let px_size = font_size * sy;
        if !px_size.is_finite() || px_size <= 0.0 {
            return;
        }
        let faces = text_font.fallback_faces();
        let upems: Vec<f32> = faces.iter().map(|face| face.units_per_em()).collect();
        let shape_faces: Vec<spiral_gyre::text::ShapeFace<'_>> =
            faces.iter().map(|face| face.shape_face()).collect();
        let glyphs = spiral_gyre::text::shape_with_faces(text, &shape_faces, 0);
        if glyphs.is_empty() {
            return;
        }
        // `y` is the top of the font-size band. Centre
        // the face's ascent+descent em box in the band
        // (CSS half-leading): faces whose extent exceeds
        // 1em (Noto: ~1.36em) would otherwise push
        // descender ink out of the line box when the
        // baseline is placed a full ascender below the
        // band top (M3-57 round 2, text_layout gate).
        // Extents come from the faces that shaped this run
        // (M3-69 review fix), never unconditionally faces[0]:
        // a `unicode-range`-gated web face can head the list
        // while shaping nothing.
        let (ascent_px, descent_px) = run_extents_px(&faces, &glyphs, text_font, px_size);
        let baseline_y = ty + (px_size - (ascent_px + descent_px)) / 2.0 + ascent_px;
        // Per-glyph advance scale (M3-69): each glyph's
        // advance is in its shaping face's font units, so
        // web faces with a non-bundle units-per-em advance
        // correctly; bundled faces all share
        // [`spiral_gyre::fonts::UNITS_PER_EM`], keeping the
        // pre-webfont arithmetic identical.
        let advance_px = |glyph: &spiral_gyre::text::ShapedGlyph| {
            let upem = upems
                .get(glyph.font_index)
                .copied()
                .unwrap_or(spiral_gyre::fonts::UNITS_PER_EM);
            glyph.advance_x as f32 * font_size * sx / upem
        };
        let mut pen_x = tx;
        for glyph in &glyphs {
            let face_ref = &faces[glyph.font_index.min(faces.len() - 1)];
            let face = face_ref.as_slice();
            let dest_left = pen_x.floor() as i32;
            let dest_top = baseline_y.floor() as i32;
            if let Some(layers) = spiral_gyre::fonts::color_layers(face, glyph.glyph_id) {
                // COLRv0/CPAL colour glyph (M3-130, ADR 0058):
                // compose each layer's outline in its palette
                // colour over the previous one at the glyph's
                // baseline and pen origin. Layered `DrawText`
                // colour does not tint the object (CSS Fonts:
                // colour glyphs paint their own palette).
                for layer in layers {
                    let Some(bitmap) = self.cached_outline_glyph(face, layer.glyph_id, px_size)
                    else {
                        continue;
                    };
                    self.blit_outline(
                        &bitmap,
                        dest_left + bitmap.left,
                        dest_top - bitmap.top,
                        layer.color,
                        clip,
                    );
                }
                pen_x += advance_px(glyph);
                continue;
            }
            // Bounded by total bytes (M3-57 review round
            // 2): rasterise, cache only while the byte
            // budget allows, and draw either way.
            let Some(bitmap) = self.cached_outline_glyph(face, glyph.glyph_id, px_size) else {
                pen_x += advance_px(glyph);
                continue;
            };
            // Floor (not truncation) keeps placement
            // translation-invariant between tile space and
            // frame space (M2-14 tile cache), as the old
            // bitmap blit did.
            self.blit_outline(
                &bitmap,
                dest_left + bitmap.left,
                dest_top - bitmap.top,
                rgba,
                clip,
            );
            pen_x += advance_px(glyph);
        }
    }

    fn cached_outline_glyph(
        &mut self,
        face: &[u8],
        glyph_id: u32,
        px_size: f32,
    ) -> Option<font::OutlineGlyphBitmap> {
        let key = (
            face.as_ptr() as usize,
            face.len(),
            glyph_id,
            px_size.to_bits(),
        );
        if let Some(cached) = self.glyph_cache.get(&key) {
            return Some(cached.clone());
        }
        let bitmap = font::rasterize_outline(face, glyph_id, px_size)?;
        let bytes = bitmap.coverage.len();
        if bytes <= GLYPH_CACHE_MAX_BYTES && self.glyph_cache_bytes + bytes <= GLYPH_CACHE_MAX_BYTES
        {
            self.glyph_cache_bytes += bytes;
            self.glyph_cache.insert(key, bitmap.clone());
        }
        Some(bitmap)
    }

    fn blit_outline(
        &mut self,
        bitmap: &font::OutlineGlyphBitmap,
        dest_left: i32,
        dest_top: i32,
        color: Rgba,
        clip: Option<(i32, i32, i32, i32)>,
    ) {
        for row in 0..bitmap.height as i32 {
            let dy = dest_top + row;
            if dy < 0 || dy >= self.height as i32 {
                continue;
            }
            if let Some((_, ly, _, hy)) = clip {
                if dy < ly || dy >= hy {
                    continue;
                }
            }
            for col in 0..bitmap.width as i32 {
                let coverage =
                    bitmap.coverage[(row as usize) * (bitmap.width as usize) + col as usize];
                if coverage == 0 {
                    continue;
                }
                let dx = dest_left + col;
                if dx < 0 || dx >= self.width as i32 {
                    continue;
                }
                if let Some((lx, _, hx, _)) = clip {
                    if dx < lx || dx >= hx {
                        continue;
                    }
                }
                let alpha = (color[3] as u32 * coverage as u32 / 255) as u8;
                if alpha == 0 {
                    continue;
                }
                let idx = (dy as u32 * self.width + dx as u32) as usize;
                self.pixels[idx] =
                    blend_pixel(self.pixels[idx], [color[0], color[1], color[2], alpha]);
            }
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

    // (The pre-M3-57 bitmap `blit_glyph` is gone: page
    // text draws outlines now. The bitmap font itself
    // remains for browser chrome in window.rs.)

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

    fn text_op(text: &str, font_size: f32) -> RenderOp {
        RenderOp::DrawText {
            x: 0.0,
            y: 0.0,
            text: text.to_string(),
            font_size,
            font: TextFont::default(),
            color: opaque(255, 255, 255),
        }
    }

    #[test]
    fn text_renders_glyphs() {
        // Outline text (M3-57): "A" at 16px draws ink, and
        // é (blank in the old bitmap font) draws ink too.
        for text in ["A", "é"] {
            let mut r = SoftwareRenderer::new(60, 24, [0, 0, 0, 0]).unwrap();
            let list = DisplayList {
                ops: vec![text_op(text, 16.0)],
            };
            r.draw(&list).unwrap();
            let drawn = r.pixels().iter().filter(|p| p[3] > 0).count();
            assert!(drawn > 0, "{text:?}: expected drawn pixels, got 0");
        }
    }

    /// Asymmetric letters come out upright, unmirrored and
    /// whole at small and enlarged sizes (M3-57 outline
    /// replacement for the bitmap orientation pin): F's top
    /// bar is its widest part and sits at the top, and h
    /// carries ink on both stems through its middle.
    #[test]
    fn glyph_orientation() {
        // Render one letter at a time so bands cannot mix
        // ink from a neighbouring glyph.
        let band_rights = |text: &str, size: f32| -> (u32, u32, u32, u32) {
            let mut r = SoftwareRenderer::new(80, 64, [0, 0, 0, 0]).unwrap();
            r.draw(&DisplayList {
                ops: vec![text_op(text, size)],
            })
            .unwrap();
            let ink = |x: u32, y: u32| r.pixels()[(y * 80 + x) as usize][3] > 0;
            let rows: Vec<u32> = (0..64).filter(|&y| (0..80).any(|x| ink(x, y))).collect();
            assert!(!rows.is_empty(), "{text} at {size}: no ink");
            let (top_row, bottom_row) = (*rows.first().unwrap(), *rows.last().unwrap());
            let height = bottom_row - top_row + 1;
            let right_in = |band: std::ops::RangeInclusive<u32>| {
                (0..80)
                    .filter(|&x| band.clone().any(|y| ink(x, y)))
                    .max()
                    .unwrap_or(0)
            };
            let top_right = right_in(top_row..=top_row + height / 4);
            let bottom_right = right_in(bottom_row - height / 4..=bottom_row);
            let mid_left = (0..80)
                .filter(|&x| (top_row + height / 3..top_row + 2 * height / 3).any(|y| ink(x, y)))
                .min()
                .unwrap_or(0);
            let mid_right = (0..80)
                .filter(|&x| (top_row + height / 3..top_row + 2 * height / 3).any(|y| ink(x, y)))
                .max()
                .unwrap_or(0);
            (top_right, bottom_right, mid_left, mid_right)
        };
        for size in [12.0f32, 36.0] {
            // F upright: top bar reaches further right
            // than the stem foot (a vertically flipped or
            // mirrored F fails this).
            let (f_top, f_bottom, _, _) = band_rights("F", size);
            assert!(
                f_top > f_bottom,
                "size {size}: F top right {f_top} must exceed bottom {f_bottom}"
            );
            // h upright: through its middle it carries ink
            // across a wide span (left stem plus arch), and
            // its top is its tall left stem only (top band
            // narrower than the middle span).
            let (h_top, _, h_mid_left, h_mid_right) = band_rights("h", size);
            assert!(
                h_mid_right > h_top && h_mid_left < h_top,
                "size {size}: h middle span {h_mid_left}..={h_mid_right} vs top right {h_top}"
            );
        }
    }

    /// A letter starts where the shaped advances of the
    /// text before it put it (M3-57): spaces and a Latin-1
    /// letter advance the pen by their bundled face
    /// advances, matching what layout measures.
    #[test]
    fn letters_advance_by_shaped_widths() {
        let first_ink = |text: &str| -> Option<u32> {
            let mut r = SoftwareRenderer::new(60, 20, [0, 0, 0, 0]).unwrap();
            r.draw(&DisplayList {
                ops: vec![text_op(text, 12.0)],
            })
            .unwrap();
            (0..60)
                .find(|&x| (0..20).any(|y| r.pixels()[y * 60 + x][3] > 0))
                .map(|x| x as u32)
        };
        let base = first_ink("I").expect("I draws ink");
        // Blank prefixes shift the I's first ink by the
        // shaped advance sum.
        let shifted = first_ink("  I").expect("space-prefixed I draws ink");
        let expected = spiral_gyre::fonts::shaped_width_px("  ", TextFont::default(), 12.0);
        let delta = shifted as f32 - base as f32;
        assert!(
            (delta - expected).abs() <= 2.0,
            "spaces shift {delta}px, shaped advance {expected}px"
        );
        // é draws ink in its own advance, and the I after
        // it lands beyond that advance.
        let e_acute_first = first_ink("é").expect("é draws ink");
        let e_acute_width = spiral_gyre::fonts::shaped_width_px("é", TextFont::default(), 12.0);
        let pair_first = first_ink("éI").filter(|&x| x == e_acute_first);
        assert!(
            pair_first.is_some(),
            "éI must start with é ink at {e_acute_first}"
        );
        let mut r = SoftwareRenderer::new(60, 20, [0, 0, 0, 0]).unwrap();
        r.draw(&DisplayList {
            ops: vec![text_op("éI", 12.0)],
        })
        .unwrap();
        let pair_last = (0..60)
            .rev()
            .find(|&x| (0..20).any(|y| r.pixels()[y * 60 + x][3] > 0))
            .expect("éI draws ink");
        assert!(
            (pair_last as f32) > e_acute_width,
            "I ink must pass é advance {e_acute_width}px, last ink at {pair_last}"
        );
    }

    /// The glyph cache is bounded by bytes, not just
    /// entries (M3-57 review round 2): many distinct
    /// large-size glyphs must not grow it past the budget,
    /// and drawing still completes.
    #[test]
    fn glyph_cache_bytes_stay_bounded() {
        let mut r = SoftwareRenderer::new(64, 64, [0, 0, 0, 0]).unwrap();
        let mut ops = Vec::new();
        // Distinct (size, glyph) keys with near-max masks:
        // sizes above the 512px raster cap upscale to
        // multi-megabyte coverage each.
        for i in 0..120u32 {
            let ch = char::from_u32(0x21 + i).expect("printable");
            ops.push(RenderOp::DrawText {
                x: 0.0,
                y: 0.0,
                text: ch.to_string(),
                font_size: 600.0 + i as f32,
                font: TextFont::default(),
                color: opaque(255, 255, 255),
            });
        }
        r.draw(&DisplayList { ops }).unwrap();
        assert!(
            r.glyph_cache_bytes <= GLYPH_CACHE_MAX_BYTES,
            "cache bytes {} must stay within budget {GLYPH_CACHE_MAX_BYTES}",
            r.glyph_cache_bytes
        );
        assert!(
            r.glyph_cache.len() < 120,
            "oversized entries must be refused caching, kept {} of 120",
            r.glyph_cache.len()
        );
    }

    /// COLRv0/CPAL colour emoji (M3-130): layered outlines
    /// compose their palette colours at the glyph's baseline
    /// and pen origin, the advance comes from the chosen
    /// face's metrics, and the single-colour outline path is
    /// untouched.
    #[test]
    fn color_emoji_draws_palette_layers_at_face_advance() {
        use spiral_gyre::fonts::{
            begin_web_font_session, end_web_font_session, WebFontFace, WebFontRegistryHandle,
        };
        const TWEMOJI: &[u8] =
            include_bytes!("../../spiral-gyre/tests/fixtures/fonts/twemoji-colr.ttf");
        let handle = WebFontRegistryHandle::new();
        let previous = begin_web_font_session(handle.session());
        let _ = handle.set_page_web_fonts(vec![WebFontFace {
            family: "Colour Emoji Test".to_string(),
            weight: 400,
            italic: false,
            bytes: std::sync::Arc::from(TWEMOJI),
            unicode_ranges: Vec::new(),
        }]);
        let font = TextFont {
            webfont_id: 1,
            webfont_session: handle.session(),
            ..TextFont::default()
        };
        assert!(
            (spiral_gyre::fonts::shaped_width_px("\u{1F600}", font, 64.0) - 64.0).abs() < 0.01,
            "Twemoji advance must be one em from its 512 upem metrics"
        );
        let draw = |text: &str| -> SoftwareRenderer {
            let mut r = SoftwareRenderer::new(200, 96, [255, 255, 255, 255]).unwrap();
            r.draw(&DisplayList {
                ops: vec![RenderOp::DrawText {
                    x: 10.0,
                    y: 8.0,
                    text: text.to_string(),
                    font_size: 64.0,
                    font,
                    color: opaque(0, 0, 0),
                }],
            })
            .unwrap();
            r
        };
        let one = draw("\u{1F600}");
        // Yellow face, dark eyes and white teeth are distinct
        // palette colours — not the black DrawText colour or
        // a monochrome outline.
        let yellow = one
            .pixels()
            .iter()
            .filter(|p| p[3] > 0 && p[0] > 200 && p[1] > 150 && p[2] < 120)
            .count();
        assert!(
            yellow > 100,
            "emoji face must draw substantial yellow palette ink, got {yellow}"
        );
        let dark = one
            .pixels()
            .iter()
            .filter(|p| p[3] > 0 && p[0] < 140 && p[1] < 120 && p[2] < 80)
            .count();
        assert!(dark > 0, "emoji eyes must draw dark brown palette ink");
        let coloured = one
            .pixels()
            .iter()
            .filter(|p| p[3] > 0 && p[0].abs_diff(p[2]) > 40)
            .count();
        assert!(
            coloured > 100,
            "emoji must draw chromatic pixels, got {coloured}"
        );
        let columns = |r: &SoftwareRenderer| -> (u32, u32) {
            let xs: Vec<u32> = (0..r.width())
                .filter(|&x| {
                    (0..r.height())
                        .any(|y| r.pixels()[(y * r.width() + x) as usize] != [255, 255, 255, 255])
                })
                .collect();
            (
                *xs.first().expect("ink present"),
                *xs.last().expect("ink present"),
            )
        };
        let (one_left, one_right) = columns(&one);
        assert!(
            one_left >= 10 && one_right < 10 + 64,
            "one emoji must sit inside its 64px advance: {one_left}..={one_right}"
        );
        let two = draw("\u{1F600}\u{1F600}");
        let (_, two_right) = columns(&two);
        assert!(
            two_right > one_right + 40,
            "second emoji advances by the face's em: one {one_right}, two {two_right}"
        );
        // Single-colour text drawn with the same fallback
        // faces stays monochrome.
        let latin = draw("A");
        assert!(
            latin.pixels().iter().all(|p| p[0] == p[1] && p[1] == p[2]),
            "single-colour outline text must stay monochrome"
        );
        end_web_font_session(previous);
        handle.clear_page_web_fonts();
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
