//! Windowed shell slice (M3-01, ADR 0030).
//!
//! A `winit` window (macOS first) presenting the same software
//! framebuffer the headless slice renders: parse → layout →
//! paint → tile-cache rasterise into a `SoftwareRenderer`,
//! then blit those pixels into a `softbuffer` surface. GPU
//! presentation stays behind this seam for M3-12; nothing here
//! touches the display list, so the window and the PNG slice
//! render identical pixels by construction.
//!
//! The named fixture corpus is the screenshot gate's subject:
//! [`screenshot_png`] renders a fixture through the identical
//! pipeline the PNG slice uses, and the gate test compares it
//! byte-for-byte against the committed fixture PNGs. The
//! window loop itself needs a display and is exercised
//! manually (`spiral-browser --window`); CI gates the pixels.
//!
//! Chrome state (tabs, URL bar) is `spiral_ui::BrowserUi` —
//! its first real consumer (ADR 0010's freeze ends here).
//! Interactive URL-bar entry and live fetch on navigate are
//! browsing plumbing (M3-02); this slice opens on a named
//! fixture and presents it.

use std::num::NonZeroU32;
use std::rc::Rc;

use spiral_render::{encode_png, Rgba, SoftwareRenderer};
use spiral_ui::BrowserUi;
use thiserror::Error;
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ElementState, WindowEvent};
use winit::event_loop::ActiveEventLoop;
use winit::keyboard::{KeyCode, PhysicalKey};
use winit::window::{Window, WindowAttributes, WindowId};

use crate::slice::{render_html_frame, SliceError};

/// Errors from the windowed shell.
#[derive(Debug, Error)]
pub enum WindowError {
    #[error("slice render: {0}")]
    Slice(#[from] SliceError),
    #[error("png encode: {0}")]
    Png(#[from] spiral_render::PngError),
    #[error("event loop: {0}")]
    EventLoop(String),
    #[error("window creation: {0}")]
    Window(String),
    #[error("surface: {0}")]
    Surface(String),
}

pub type WindowResult<T> = std::result::Result<T, WindowError>;

/// One named page in the fixture corpus the shell can open
/// and the screenshot gate renders.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FixturePage {
    /// Corpus name (`alpha`, `beta`); also the committed PNG
    /// stem (`alpha-slice.png`).
    pub name: &'static str,
    /// URL the fixture is presented as (logging/identity).
    pub url: &'static str,
    /// Fixture HTML, byte-identical to the corpus file under
    /// `tests/fixtures/`.
    pub html: &'static str,
}

/// The named fixture corpus. The HTML is `include_str!`d from
/// the integration-test fixtures so the window, the slice and
/// the screenshot gate can never drift onto different pages.
pub const FIXTURE_CORPUS: &[FixturePage] = &[
    FixturePage {
        name: "alpha",
        url: "spiral-fixture://alpha/",
        html: include_str!("../tests/fixtures/alpha.html"),
    },
    FixturePage {
        name: "beta",
        url: "spiral-fixture://beta/",
        html: include_str!("../tests/fixtures/beta.html"),
    },
];

/// The fixture with this corpus name, if any.
#[must_use]
pub fn fixture_by_name(name: &str) -> Option<&'static FixturePage> {
    FIXTURE_CORPUS.iter().find(|page| page.name == name)
}

/// Window configuration for [`run_window`].
#[derive(Clone, Debug)]
pub struct WindowConfig {
    /// Window title.
    pub title: String,
    /// Initial logical width in pixels.
    pub width: u32,
    /// Initial logical height in pixels.
    pub height: u32,
}

impl Default for WindowConfig {
    fn default() -> Self {
        Self {
            title: "Spiral Browser".to_string(),
            width: 1024,
            height: 768,
        }
    }
}

/// Render a fixture to the software framebuffer the window
/// presents. Same pipeline as the PNG slice (see
/// [`crate::render_html_frame`]).
pub fn render_fixture_frame(fixture: &FixturePage) -> WindowResult<SoftwareRenderer> {
    Ok(render_html_frame(fixture.html, fixture.url)?)
}

/// Render a fixture to PNG bytes — the screenshot the gate
/// compares against the committed fixture PNG.
pub fn screenshot_png(fixture: &FixturePage) -> WindowResult<Vec<u8>> {
    let frame = render_fixture_frame(fixture)?;
    Ok(encode_png(&frame)?)
}

/// Pack one RGBA pixel into softbuffer's `u32` layout
/// (`0xAARRGGBB` on every platform softbuffer supports).
#[must_use]
pub const fn pack_pixel(px: Rgba) -> u32 {
    ((px[3] as u32) << 24) | ((px[0] as u32) << 16) | ((px[1] as u32) << 8) | (px[2] as u32)
}

/// Blit a frame into a window-sized `u32` buffer: frame pixels
/// anchored top-left at native size, everything else filled
/// with `background`. Pure and headless-testable; the window
/// loop is a thin driver around it.
pub fn blit_frame(
    frame: &[Rgba],
    frame_w: u32,
    frame_h: u32,
    out: &mut [u32],
    out_w: u32,
    out_h: u32,
    background: u32,
) {
    out.fill(background);
    let copy_w = frame_w.min(out_w) as usize;
    let copy_h = frame_h.min(out_h) as usize;
    let out_stride = out_w as usize;
    for y in 0..copy_h {
        let src_row = y * frame_w as usize;
        let dst_row = y * out_stride;
        for x in 0..copy_w {
            out[dst_row + x] = pack_pixel(frame[src_row + x]);
        }
    }
}

struct WindowSurface {
    window: Rc<Window>,
    // Kept alive for the surface's lifetime: softbuffer's
    // Surface borrows the display context's platform state
    // even though the Rust type does not express a borrow.
    #[allow(dead_code)]
    context: softbuffer::Context<winit::event_loop::OwnedDisplayHandle>,
    surface: softbuffer::Surface<winit::event_loop::OwnedDisplayHandle, Rc<Window>>,
}

struct ShellApp {
    config: WindowConfig,
    fixture: &'static FixturePage,
    frame: SoftwareRenderer,
    background: u32,
    ui: BrowserUi,
    surface_state: Option<WindowSurface>,
}

impl ShellApp {
    fn new(config: WindowConfig, fixture: &'static FixturePage) -> WindowResult<Self> {
        let frame = render_fixture_frame(fixture)?;
        let mut ui = BrowserUi::new();
        ui.add_tab(fixture.url);
        ui.set_url_bar(fixture.url);
        Ok(Self {
            config,
            fixture,
            frame,
            // Theme background is the slice's white page canvas;
            // the window presents the same value outside the
            // frame so screenshot and window agree.
            background: pack_pixel([255, 255, 255, 255]),
            ui,
            surface_state: None,
        })
    }

    fn draw(&mut self) {
        let Some(state) = self.surface_state.as_mut() else {
            return;
        };
        let size = state.window.inner_size();
        let (w, h) = (size.width.max(1), size.height.max(1));
        let (Some(nw), Some(nh)) = (NonZeroU32::new(w), NonZeroU32::new(h)) else {
            return;
        };
        if state.surface.resize(nw, nh).is_err() {
            return;
        }
        let frame_w = self.frame.width();
        let frame_h = self.frame.height();
        let pixels = self.frame.pixels().to_vec();
        let background = self.background;
        if let Ok(mut buffer) = state.surface.buffer_mut() {
            blit_frame(&pixels, frame_w, frame_h, &mut buffer, w, h, background);
            let _ = buffer.present();
        }
    }
}

impl ApplicationHandler for ShellApp {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.surface_state.is_some() {
            return;
        }
        let attrs = WindowAttributes::default()
            .with_title(self.config.title.clone())
            .with_inner_size(LogicalSize::new(self.config.width, self.config.height));
        let window = match event_loop.create_window(attrs) {
            Ok(window) => Rc::new(window),
            Err(err) => {
                log::error!("window creation failed: {err}");
                event_loop.exit();
                return;
            }
        };
        let context = match softbuffer::Context::new(event_loop.owned_display_handle()) {
            Ok(context) => context,
            Err(err) => {
                log::error!("softbuffer context failed: {err}");
                event_loop.exit();
                return;
            }
        };
        let surface = match softbuffer::Surface::new(&context, window.clone()) {
            Ok(surface) => surface,
            Err(err) => {
                log::error!("softbuffer surface failed: {err}");
                event_loop.exit();
                return;
            }
        };
        window.request_redraw();
        self.surface_state = Some(WindowSurface {
            window,
            context,
            surface,
        });
        log::info!(
            "windowed shell opened fixture {} ({}, url bar focused: {})",
            self.fixture.name,
            self.ui.url_bar(),
            self.ui.url_bar_focused()
        );
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        _window_id: WindowId,
        event: WindowEvent,
    ) {
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::KeyboardInput { event: key, .. }
                if key.state == ElementState::Pressed
                    && matches!(key.physical_key, PhysicalKey::Code(KeyCode::Escape)) =>
            {
                event_loop.exit();
            }
            WindowEvent::Resized(_) | WindowEvent::RedrawRequested => {
                self.draw();
            }
            _ => {}
        }
    }
}

/// Open the window presenting `fixture` and run the event loop
/// until the window closes (Esc or the close button). Must be
/// called from the main thread (winit platform requirement).
pub fn run_window(config: WindowConfig, fixture: &'static FixturePage) -> WindowResult<()> {
    let mut app = ShellApp::new(config, fixture)?;
    let event_loop = winit::event_loop::EventLoop::new()
        .map_err(|err| WindowError::EventLoop(err.to_string()))?;
    app.ui.set_url_bar(fixture.url);
    event_loop
        .run_app(&mut app)
        .map_err(|err| WindowError::EventLoop(err.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corpus_names_are_unique_and_html_present() {
        let mut names: Vec<&str> = FIXTURE_CORPUS.iter().map(|page| page.name).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), FIXTURE_CORPUS.len());
        for page in FIXTURE_CORPUS {
            assert!(!page.html.trim().is_empty(), "{} html", page.name);
            assert!(page.url.starts_with("spiral-fixture://"), "{}", page.url);
        }
        assert_eq!(
            fixture_by_name("alpha").map(|page| page.name),
            Some("alpha")
        );
        assert_eq!(fixture_by_name("nope"), None);
    }

    #[test]
    fn pack_pixel_layout() {
        assert_eq!(pack_pixel([0x11, 0x22, 0x33, 0xFF]), 0xFF11_2233);
        assert_eq!(pack_pixel([0, 0, 0, 0]), 0);
    }

    #[test]
    fn blit_frame_anchors_top_left_and_fills_background() {
        let frame: Vec<Rgba> = vec![[255, 0, 0, 255], [0, 255, 0, 255]];
        let mut out = vec![0u32; 8];
        blit_frame(&frame, 2, 1, &mut out, 4, 2, 0xAABB_CCDD);
        assert_eq!(out[0], pack_pixel([255, 0, 0, 255]));
        assert_eq!(out[1], pack_pixel([0, 255, 0, 255]));
        assert_eq!(out[2], 0xAABB_CCDD);
        assert_eq!(out[4], 0xAABB_CCDD);
    }

    #[test]
    fn blit_frame_crops_when_window_is_smaller() {
        let frame: Vec<Rgba> = vec![[1, 2, 3, 255]; 6];
        let mut out = vec![0u32; 2];
        blit_frame(&frame, 3, 2, &mut out, 2, 1, 0);
        assert_eq!(out, vec![pack_pixel([1, 2, 3, 255]); 2]);
    }

    /// Screenshot gate (M3-01): every corpus fixture renders
    /// byte-identical PNG to the committed fixture, so a
    /// rendering regression fails here instead of shipping
    /// silently. The committed PNGs were regenerated at M3-01
    /// from current output (alpha 5509 B, beta 6092 B — the
    /// sizes M2-14 recorded): the M1-03-era committed bytes
    /// (5662/6416 B) were already stale before M2-14, as that
    /// task recorded, because layout/paint evolved underneath
    /// them. This gate pins the regenerated baseline; a
    /// deliberate rendering change must regenerate deliberately.
    #[test]
    fn screenshot_gate_matches_committed_fixtures() {
        for fixture in FIXTURE_CORPUS {
            let png = screenshot_png(fixture).expect("screenshot renders");
            let committed = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures")
                .join(format!("{}-slice.png", fixture.name));
            let expected = std::fs::read(&committed).expect("committed fixture PNG");
            assert_eq!(
                png,
                expected,
                "{} screenshot diverged from committed fixture {}",
                fixture.name,
                committed.display()
            );
        }
    }

    #[test]
    fn distinct_fixtures_render_distinct_screenshots() {
        let alpha = screenshot_png(fixture_by_name("alpha").expect("alpha")).expect("alpha png");
        let beta = screenshot_png(fixture_by_name("beta").expect("beta")).expect("beta png");
        assert_ne!(alpha, beta);
    }
}
