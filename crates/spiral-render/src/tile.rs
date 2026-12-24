//! Tiled rendering: a picture cache above the software
//! rasteriser (M2-14).
//!
//! The frame is divided into fixed-size tiles. Each tile
//! is rasterised independently from the sub-list of ops
//! intersecting it ([`DisplayList::sublist_for_rect`],
//! translated by the negative tile origin into a
//! tile-sized [`SoftwareRenderer`]) and cached with a
//! content fingerprint of those ops. Re-rendering the
//! same list reuses every tile whose fingerprint still
//! matches and whose rectangle the caller's
//! [`DirtyRegion`] does not intersect; anything else is
//! re-rasterised. This is the retained-picture-cache
//! shape WebRender, Chromium and Ladybird converged on,
//! with the software rasteriser behind the tile
//! interface — a `vello_cpu` rasteriser can sit behind
//! the same seam later without changing callers.
//!
//! Correctness relies on two invariants, both tested
//! below: a tile rasterised from its filtered sub-list
//! is pixel-identical to the same region of the whole
//! list rendered directly, and the fingerprint covers
//! every op that can affect the tile (the background
//! included), so a changed list never serves stale
//! pixels. The dirty region is then an explicit
//! invalidation accelerator — it forces a re-raster
//! even when the fingerprint still matches — with the
//! fingerprint as the safety net under caller-managed
//! invalidation.

use std::collections::{HashMap, VecDeque};

use spiral_paint::{DirtyRegion, DisplayList, PaintRect, RenderOp};

use crate::software::{RenderError, Rgba, SoftwareRenderer, Transform};

/// Coordinates of a tile in the tile grid: column `x`,
/// row `y`, each counting from the frame's top-left.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TileCoord {
    pub x: u32,
    pub y: u32,
}

/// One rasterised tile plus the fingerprint of the ops
/// that produced it.
struct CachedTile {
    fingerprint: u64,
    width: u32,
    height: u32,
    pixels: Vec<Rgba>,
}

impl CachedTile {
    fn rect(&self, coord: TileCoord, tile_size: u32) -> PaintRect {
        PaintRect::new(
            (coord.x * tile_size) as f32,
            (coord.y * tile_size) as f32,
            self.width as f32,
            self.height as f32,
        )
    }
}

/// Bounded LRU picture cache of rasterised tiles.
///
/// Capacity is in tiles. A capacity of zero disables
/// storage (every render re-rasterises; correct pixels,
/// no reuse). Eviction removes the least-recently-used
/// tile; a cache hit counts as use.
pub struct TileCache {
    tile_size: u32,
    capacity: usize,
    tiles: HashMap<TileCoord, CachedTile>,
    /// Least-recently-used first; mirrors `tiles` keys.
    recency: VecDeque<TileCoord>,
    hits: u64,
    misses: u64,
}

impl TileCache {
    /// Default tile edge length in pixels.
    pub const DEFAULT_TILE_SIZE: u32 = 256;
    /// Default capacity in tiles (holds a 1024x768 frame
    /// at the default tile size, with room to spare).
    pub const DEFAULT_CAPACITY: usize = 64;

    /// Create a cache. `tile_size` must be non-zero;
    /// `capacity` may be zero (caching disabled).
    pub fn new(tile_size: u32, capacity: usize) -> Result<Self, RenderError> {
        if tile_size == 0 {
            return Err(RenderError::InvalidSize {
                width: tile_size,
                height: tile_size,
            });
        }
        Ok(Self {
            tile_size,
            capacity,
            tiles: HashMap::new(),
            recency: VecDeque::new(),
            hits: 0,
            misses: 0,
        })
    }

    /// Tile edge length in pixels.
    #[must_use]
    pub fn tile_size(&self) -> u32 {
        self.tile_size
    }

    /// Number of tiles currently cached.
    #[must_use]
    pub fn cached_tile_count(&self) -> usize {
        self.tiles.len()
    }

    /// Tiles served from cache since creation.
    #[must_use]
    pub fn cache_hits(&self) -> u64 {
        self.hits
    }

    /// Tiles rasterised since creation.
    #[must_use]
    pub fn cache_misses(&self) -> u64 {
        self.misses
    }

    /// Drop every cached tile intersecting `region`.
    /// Tiles are keyed by grid position, so a region
    /// that only partially covers a tile still drops
    /// that whole tile (re-rasterising it whole is the
    /// conservative, always-correct choice).
    pub fn invalidate(&mut self, region: &DirtyRegion) {
        if region.is_empty() {
            return;
        }
        let tile_size = self.tile_size;
        let mut doomed: Vec<TileCoord> = Vec::new();
        for (coord, tile) in &self.tiles {
            if region.intersects(tile.rect(*coord, tile_size)) {
                doomed.push(*coord);
            }
        }
        for coord in &doomed {
            self.tiles.remove(coord);
        }
        self.recency.retain(|c| !doomed.contains(c));
    }

    /// Drop every cached tile.
    pub fn invalidate_all(&mut self) {
        self.tiles.clear();
        self.recency.clear();
    }

    /// Render `list` into a `width`x`height` framebuffer
    /// cleared to `bg`, reusing cached tiles whose
    /// content fingerprint matches and which `dirty`
    /// does not intersect.
    ///
    /// # Errors
    ///
    /// [`RenderError::InvalidSize`] for a zero dimension;
    /// rasteriser errors (e.g. layer underflow in a
    /// hand-built list) propagate unchanged.
    pub fn render(
        &mut self,
        list: &DisplayList,
        width: u32,
        height: u32,
        bg: Rgba,
        dirty: &DirtyRegion,
    ) -> Result<SoftwareRenderer, RenderError> {
        if width == 0 || height == 0 {
            return Err(RenderError::InvalidSize { width, height });
        }
        let expected =
            (width as usize)
                .checked_mul(height as usize)
                .ok_or(RenderError::PixelBufferSize {
                    width,
                    height,
                    actual: 0,
                })?;
        let mut frame = vec![bg; expected];
        let tiles_x = width.div_ceil(self.tile_size);
        let tiles_y = height.div_ceil(self.tile_size);
        for ty in 0..tiles_y {
            for tx in 0..tiles_x {
                let coord = TileCoord { x: tx, y: ty };
                let origin_x = tx * self.tile_size;
                let origin_y = ty * self.tile_size;
                let tile_w = self.tile_size.min(width - origin_x);
                let tile_h = self.tile_size.min(height - origin_y);
                let rect = PaintRect::new(
                    origin_x as f32,
                    origin_y as f32,
                    tile_w as f32,
                    tile_h as f32,
                );
                let sublist = list.sublist_for_rect(rect);
                let fingerprint = tile_fingerprint(&sublist, bg, tile_w, tile_h);
                let hit = if dirty.intersects(rect) {
                    None
                } else {
                    self.tiles.get(&coord).filter(|t| {
                        t.fingerprint == fingerprint && t.width == tile_w && t.height == tile_h
                    })
                };
                if let Some(tile) = hit {
                    self.hits += 1;
                    blit(
                        &mut frame,
                        width,
                        origin_x,
                        origin_y,
                        &tile.pixels,
                        tile.width,
                        tile.height,
                    );
                    self.touch(coord);
                    continue;
                }
                self.misses += 1;
                let mut renderer = SoftwareRenderer::new(tile_w, tile_h, bg)?;
                let shifted = DisplayList {
                    ops: vec![RenderOp::Transform {
                        matrix: Transform::translate(-(origin_x as f32), -(origin_y as f32)).into(),
                        ops: sublist.ops,
                    }],
                };
                renderer.draw(&shifted)?;
                let pixels = renderer.into_pixels();
                blit(
                    &mut frame, width, origin_x, origin_y, &pixels, tile_w, tile_h,
                );
                self.store(
                    coord,
                    CachedTile {
                        fingerprint,
                        width: tile_w,
                        height: tile_h,
                        pixels,
                    },
                );
            }
        }
        SoftwareRenderer::from_pixels(width, height, frame)
    }

    fn touch(&mut self, coord: TileCoord) {
        if let Some(pos) = self.recency.iter().position(|c| *c == coord) {
            let _ = self.recency.remove(pos);
            self.recency.push_back(coord);
        }
    }

    fn store(&mut self, coord: TileCoord, tile: CachedTile) {
        if self.capacity == 0 {
            return;
        }
        let existed = self.tiles.insert(coord, tile).is_some();
        if existed {
            self.touch(coord);
        } else {
            self.recency.push_back(coord);
        }
        while self.tiles.len() > self.capacity {
            let Some(oldest) = self.recency.pop_front() else {
                break;
            };
            self.tiles.remove(&oldest);
        }
    }
}

/// Stable content fingerprint for one tile: FNV-1a over
/// the tile dimensions, background colour and the
/// filtered ops' `Debug` form. Deterministic across
/// calls and runs, unlike `DefaultHasher` whose keys
/// are not part of its stability contract. This is a
/// cache key, not a security digest.
fn tile_fingerprint(list: &DisplayList, bg: Rgba, width: u32, height: u32) -> u64 {
    const OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;
    let mut hash = OFFSET;
    let mut mix = |bytes: &[u8]| {
        for byte in bytes {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(PRIME);
        }
    };
    mix(&width.to_le_bytes());
    mix(&height.to_le_bytes());
    mix(&bg);
    let rendered = format!("{:?}", list.ops);
    mix(rendered.as_bytes());
    hash
}

fn blit(
    frame: &mut [Rgba],
    frame_width: u32,
    origin_x: u32,
    origin_y: u32,
    pixels: &[Rgba],
    tile_width: u32,
    tile_height: u32,
) {
    let dst_stride = frame_width as usize;
    let src_stride = tile_width as usize;
    for row in 0..tile_height as usize {
        let dst_start = (origin_y as usize + row) * dst_stride + origin_x as usize;
        let src_start = row * src_stride;
        frame[dst_start..dst_start + src_stride]
            .copy_from_slice(&pixels[src_start..src_start + src_stride]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use spiral_paint::Color;

    fn opaque(r: u8, g: u8, b: u8) -> Color {
        Color { r, g, b, a: 1.0 }
    }

    fn fill(x: f32, y: f32, w: f32, h: f32, color: Color) -> RenderOp {
        RenderOp::FillRect {
            x,
            y,
            width: w,
            height: h,
            color,
        }
    }

    fn rich_list() -> DisplayList {
        DisplayList {
            ops: vec![
                // Crosses every tile boundary in a 90x70 frame at tile 32.
                fill(0.0, 0.0, 100.0, 100.0, opaque(200, 30, 30)),
                RenderOp::DrawText {
                    x: 5.0,
                    y: 40.0,
                    text: "Tile".to_string(),
                    font_size: 14.0,
                    font: spiral_gyre::TextFont::default(),
                    color: opaque(255, 255, 255),
                },
                RenderOp::Clip {
                    x: 10.0,
                    y: 10.0,
                    width: 50.0,
                    height: 50.0,
                    ops: vec![fill(0.0, 0.0, 90.0, 70.0, opaque(30, 200, 30))],
                },
                RenderOp::Transform {
                    matrix: Transform::translate(60.0, 50.0).into(),
                    ops: vec![fill(0.0, 0.0, 40.0, 30.0, opaque(30, 30, 200))],
                },
                RenderOp::PushLayer { opacity: 0.5 },
                fill(20.0, 20.0, 60.0, 20.0, opaque(240, 240, 0)),
                RenderOp::PopLayer,
                RenderOp::DrawImage {
                    x: 70.0,
                    y: 5.0,
                    width: 16.0,
                    height: 16.0,
                    data: std::sync::Arc::from(vec![
                        255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 0, 255,
                    ]),
                    img_width: 2,
                    img_height: 2,
                },
                RenderOp::StrokeRect {
                    x: 30.0,
                    y: 55.0,
                    width: 30.0,
                    height: 12.0,
                    color: opaque(0, 0, 0),
                    stroke_width: 2.0,
                },
            ],
        }
    }

    fn direct(list: &DisplayList, w: u32, h: u32, bg: Rgba) -> Vec<Rgba> {
        let mut renderer = SoftwareRenderer::new(w, h, bg).unwrap();
        renderer.draw(list).unwrap();
        renderer.into_pixels()
    }

    fn dirty_all(w: u32, h: u32) -> DirtyRegion {
        let mut dirty = DirtyRegion::new();
        dirty.mark(PaintRect::new(0.0, 0.0, w as f32, h as f32));
        dirty
    }

    fn assert_pixels_equal(expected: &[Rgba], got: &[Rgba], width: u32) {
        assert_eq!(expected.len(), got.len());
        let mut mismatches = 0usize;
        let mut first: Option<(usize, Rgba, Rgba)> = None;
        for (i, (e, g)) in expected.iter().zip(got.iter()).enumerate() {
            if e != g {
                mismatches += 1;
                if first.is_none() {
                    first = Some((i, *e, *g));
                }
            }
        }
        if let Some((i, e, g)) = first {
            panic!(
                "{mismatches} mismatched pixels; first at {} (x={}, y={}): expected {e:?}, got {g:?}",
                i,
                i as u32 % width,
                i as u32 / width,
                e = e,
                g = g
            );
        }
    }

    #[test]
    fn tile_frame_matches_direct_render() {
        let list = rich_list();
        let bg = [10, 10, 10, 255];
        let expected = direct(&list, 90, 70, bg);
        let mut cache = TileCache::new(32, 64).unwrap();
        let got = cache.render(&list, 90, 70, bg, &dirty_all(90, 70)).unwrap();
        assert_pixels_equal(&expected, got.pixels(), 90);
        assert_eq!(cache.cached_tile_count(), 9);
    }

    #[test]
    fn fractional_text_crossing_tile_boundary_matches_direct() {
        // Regression (M2-14 diag): glyph placement must
        // be translation-invariant — fractional text
        // positions straddling a tile edge rasterise
        // identically in tile space and frame space.
        let list = DisplayList {
            ops: vec![RenderOp::DrawText {
                x: 30.4,
                y: 4.2,
                text: "Boundary".to_string(),
                font_size: 16.0,
                font: spiral_gyre::TextFont::default(),
                color: opaque(0, 0, 0),
            }],
        };
        let bg = [255, 255, 255, 255];
        let mut cache = TileCache::new(32, 8).unwrap();
        let tiled = cache.render(&list, 64, 32, bg, &dirty_all(64, 32)).unwrap();
        assert_pixels_equal(&direct(&list, 64, 32, bg), tiled.pixels(), 64);
    }

    /// Descenders crossing a tile boundary must survive
    /// tiled rendering (M3-57 review round 1): at 16px the
    /// ink bottom reaches ~y + 1.16em, past the old
    /// `y + font_size + 1` bound, so a tile starting in
    /// that band filtered the op out entirely.
    #[test]
    fn descender_crossing_tile_boundary_matches_direct() {
        let list = DisplayList {
            ops: vec![RenderOp::DrawText {
                x: 5.0,
                y: 15.0,
                text: "gypq".to_string(),
                font_size: 16.0,
                font: spiral_gyre::TextFont::default(),
                color: opaque(0, 0, 0),
            }],
        };
        let bg = [255, 255, 255, 255];
        let mut cache = TileCache::new(32, 8).unwrap();
        let tiled = cache.render(&list, 64, 48, bg, &dirty_all(64, 48)).unwrap();
        assert_pixels_equal(&direct(&list, 64, 48, bg), tiled.pixels(), 64);
        // The descender ink really is below the y=32 tile
        // boundary in the tiled frame (not matched by
        // both renders clipping it equally).
        let below = (32..48)
            .flat_map(|y| (0..64).map(move |x| (x, y)))
            .filter(|&(x, y)| tiled.pixels()[(y * 64 + x) as usize] != bg)
            .count();
        assert!(below > 0, "descender ink must cross the tile boundary");
    }

    /// Negative left bearings crossing a tile boundary
    /// must survive tiled rendering (M3-57 review round
    /// 2): J inks left of its pen position, so bounds
    /// starting at the op x filtered the op out of the
    /// tile left of the boundary. At 48px the bearing is
    /// several pixels — robustly left of x=64.
    #[test]
    fn left_bearing_crossing_tile_boundary_matches_direct() {
        let list = DisplayList {
            ops: vec![RenderOp::DrawText {
                x: 64.0,
                y: 4.0,
                text: "J".to_string(),
                font_size: 48.0,
                font: spiral_gyre::TextFont::default(),
                color: opaque(0, 0, 0),
            }],
        };
        let bg = [255, 255, 255, 255];
        let mut cache = TileCache::new(64, 8).unwrap();
        let tiled = cache
            .render(&list, 128, 64, bg, &dirty_all(128, 64))
            .unwrap();
        assert_pixels_equal(&direct(&list, 128, 64, bg), tiled.pixels(), 128);
        let left_ink = (0..64)
            .flat_map(|y| (0..64).map(move |x| (x, y)))
            .filter(|&(x, y)| tiled.pixels()[(y * 128 + x) as usize] != bg)
            .count();
        assert!(
            left_ink > 0,
            "J ink left of the x=64 boundary must survive tiling"
        );
    }

    #[test]
    fn second_render_hits_cache() {
        let list = rich_list();
        let bg = [0, 0, 0, 255];
        let mut cache = TileCache::new(32, 64).unwrap();
        let first = cache.render(&list, 90, 70, bg, &dirty_all(90, 70)).unwrap();
        assert_eq!(cache.cache_misses(), 9);
        assert_eq!(cache.cache_hits(), 0);
        let second = cache
            .render(&list, 90, 70, bg, &DirtyRegion::new())
            .unwrap();
        assert_eq!(second.pixels(), first.pixels());
        assert_eq!(cache.cache_hits(), 9);
        assert_eq!(cache.cache_misses(), 9);
    }

    #[test]
    fn dirty_rect_rerasters_only_intersecting_tile() {
        let list = rich_list();
        let bg = [0, 0, 0, 255];
        let mut cache = TileCache::new(32, 64).unwrap();
        cache.render(&list, 64, 64, bg, &dirty_all(64, 64)).unwrap();
        let misses_before = cache.cache_misses();
        let mut dirty = DirtyRegion::new();
        dirty.mark(PaintRect::new(0.0, 0.0, 32.0, 32.0));
        let frame = cache.render(&list, 64, 64, bg, &dirty).unwrap();
        assert_eq!(cache.cache_misses() - misses_before, 1);
        assert_eq!(frame.pixels(), direct(&list, 64, 64, bg).as_slice());
    }

    #[test]
    fn changed_op_invalidates_via_fingerprint() {
        let bg = [0, 0, 0, 255];
        let list_a = DisplayList {
            ops: vec![fill(0.0, 0.0, 64.0, 64.0, opaque(255, 0, 0))],
        };
        let list_b = DisplayList {
            ops: vec![fill(0.0, 0.0, 64.0, 64.0, opaque(0, 0, 255))],
        };
        let mut cache = TileCache::new(32, 64).unwrap();
        let a = cache
            .render(&list_a, 64, 64, bg, &dirty_all(64, 64))
            .unwrap();
        assert_eq!(a.pixels()[0], [255, 0, 0, 255]);
        // No dirty marks: the fingerprint alone must
        // catch the colour change.
        let b = cache
            .render(&list_b, 64, 64, bg, &DirtyRegion::new())
            .unwrap();
        assert_eq!(b.pixels()[0], [0, 0, 255, 255]);
        assert_eq!(b.pixels(), direct(&list_b, 64, 64, bg).as_slice());
    }

    #[test]
    fn invalidate_drops_intersecting_tiles() {
        let list = rich_list();
        let bg = [0, 0, 0, 255];
        let mut cache = TileCache::new(32, 64).unwrap();
        cache.render(&list, 64, 64, bg, &dirty_all(64, 64)).unwrap();
        assert_eq!(cache.cached_tile_count(), 4);
        let mut region = DirtyRegion::new();
        region.mark(PaintRect::new(32.0, 0.0, 32.0, 64.0));
        cache.invalidate(&region);
        assert_eq!(cache.cached_tile_count(), 2);
        cache.invalidate_all();
        assert_eq!(cache.cached_tile_count(), 0);
    }

    #[test]
    fn capacity_evicts_least_recently_used() {
        let list = rich_list();
        let bg = [0, 0, 0, 255];
        let mut cache = TileCache::new(32, 2).unwrap();
        let frame = cache.render(&list, 96, 32, bg, &dirty_all(96, 32)).unwrap();
        assert_eq!(cache.cached_tile_count(), 2);
        assert_eq!(frame.pixels(), direct(&list, 96, 32, bg).as_slice());
        // Re-rendering still produces correct pixels
        // (evicted tiles simply re-rasterise).
        let again = cache
            .render(&list, 96, 32, bg, &DirtyRegion::new())
            .unwrap();
        assert_eq!(again.pixels(), frame.pixels());
        assert_eq!(cache.cached_tile_count(), 2);
    }

    #[test]
    fn zero_capacity_never_stores_but_renders() {
        let list = rich_list();
        let bg = [0, 0, 0, 255];
        let mut cache = TileCache::new(32, 0).unwrap();
        let frame = cache.render(&list, 64, 64, bg, &dirty_all(64, 64)).unwrap();
        assert_eq!(cache.cached_tile_count(), 0);
        assert_eq!(frame.pixels(), direct(&list, 64, 64, bg).as_slice());
        cache
            .render(&list, 64, 64, bg, &DirtyRegion::new())
            .unwrap();
        assert_eq!(cache.cache_hits(), 0);
    }

    #[test]
    fn invalid_sizes_are_errors() {
        assert!(matches!(
            TileCache::new(0, 4),
            Err(RenderError::InvalidSize { .. })
        ));
        let mut cache = TileCache::new(32, 4).unwrap();
        let list = DisplayList { ops: Vec::new() };
        assert!(matches!(
            cache.render(&list, 0, 10, [0, 0, 0, 255], &DirtyRegion::new()),
            Err(RenderError::InvalidSize { .. })
        ));
        assert_eq!(cache.tile_size(), 32);
    }

    #[test]
    fn layer_underflow_propagates() {
        let list = DisplayList {
            ops: vec![RenderOp::PopLayer],
        };
        let mut cache = TileCache::new(32, 4).unwrap();
        let result = cache.render(&list, 16, 16, [0, 0, 0, 255], &dirty_all(16, 16));
        assert!(matches!(result, Err(RenderError::LayerUnderflow)));
    }
}
