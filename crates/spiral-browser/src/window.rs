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
//! M3-02 adds the browsing plumbing on this shell: a stored-
//! DOM `PageSession` the window navigates (URL bar entry,
//! fetch on navigate), find-in-page over that DOM (Cmd/Ctrl+F),
//! confined downloads of the current page (Cmd/Ctrl+D), and
//! profile-partitioned history (`HistoryStore`). Fetches run
//! synchronously on the event-loop thread (slice-scale pages);
//! everything stateful is a plain method on `ShellApp` so it
//! tests headlessly — the loop itself is manual-only, as in
//! M3-01, and CI gates the identical pixels and state.

use std::num::NonZeroU32;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{SystemTime, UNIX_EPOCH};

use spiral_net::DnsResolver;
use spiral_network::Client;
use spiral_render::{encode_png, Rgba, SoftwareRenderer};
use spiral_storage::{HistoryStore, ProfileMode};
use spiral_ui::BrowserUi;
use thiserror::Error;
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ElementState, WindowEvent};
use winit::event_loop::ActiveEventLoop;
use winit::keyboard::{KeyCode, ModifiersState, PhysicalKey};
use winit::window::{Window, WindowAttributes, WindowId};

use crate::downloads::{suggested_filename, DownloadManager, DownloadRecord};
use crate::mcp::PageSession;
use crate::slice::{render_dom_frame, render_html_frame, SliceError};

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
    #[error("session: {0}")]
    Session(String),
    #[error("navigate: {0}")]
    Navigate(String),
    #[error("download: {0}")]
    Download(String),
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
    /// Initial URL to navigate to on open (M3-02); `None`
    /// opens the fixture corpus page instead.
    pub url: Option<String>,
    /// Profile directory holding the durable history
    /// snapshot (`history.postcard`); `None` keeps history
    /// in memory only for this window.
    pub history_dir: Option<PathBuf>,
    /// Ephemeral profile: history lives for the window only
    /// and is never written to disk.
    pub ephemeral: bool,
    /// Directory downloads land in; defaults to the process
    /// working directory.
    pub downloads_dir: Option<PathBuf>,
    /// Service worker script to register on open (M3-03);
    /// its scope then intercepts navigations in this shell.
    pub service_worker_url: Option<String>,
}

impl Default for WindowConfig {
    fn default() -> Self {
        Self {
            title: "Spiral Browser".to_string(),
            width: 1024,
            height: 768,
            url: None,
            history_dir: None,
            ephemeral: false,
            downloads_dir: None,
            service_worker_url: None,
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

/// Which chrome editor (if any) owns keyboard input. The
/// window handler maps physical keys into this state; the
/// transitions are plain methods so they are testable without
/// a display.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ChromeMode {
    /// Keys are window commands (Cmd/Ctrl+L/F/D, Esc).
    Normal,
    /// Typing edits the URL bar; Enter navigates.
    UrlBar,
    /// Typing edits the find query live; Enter cycles matches.
    Find,
}

struct ShellApp {
    config: WindowConfig,
    fixture: &'static FixturePage,
    frame: SoftwareRenderer,
    background: u32,
    ui: BrowserUi,
    surface_state: Option<WindowSurface>,
    /// Service worker registry consulted on every navigation
    /// (M3-03; also held by the session).
    service_workers: std::sync::Arc<crate::service_worker::ServiceWorkerRegistry>,
    /// Stored-DOM page session for the loaded page. The shell
    /// session is the user's own browsing (unconfined client);
    /// agent/MCP sessions keep their confined clients.
    session: PageSession,
    /// Profile-partitioned history (M3-02).
    history: HistoryStore,
    /// Durable history snapshot path, when configured.
    history_path: Option<PathBuf>,
    /// Confined download manager (M3-02).
    downloads: DownloadManager,
    downloads_dir: PathBuf,
    /// Runs the blocking fetch work for the event loop's
    /// synchronous handlers (slice-scale pages; a loading
    /// indicator is shell polish, not plumbing).
    runtime: tokio::runtime::Runtime,
    mode: ChromeMode,
    /// Text being edited in UrlBar/Find mode.
    chrome_text: String,
    modifiers: ModifiersState,
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Map a physical key code to the character it types on a US
/// layout (the slice's documented limitation; IME/text-input
/// handling is a later shell pass). `shift` uppercases
/// letters and shifts digit row symbols.
fn char_for_code(code: KeyCode, shift: bool) -> Option<char> {
    let ch = match code {
        KeyCode::KeyA => 'a',
        KeyCode::KeyB => 'b',
        KeyCode::KeyC => 'c',
        KeyCode::KeyD => 'd',
        KeyCode::KeyE => 'e',
        KeyCode::KeyF => 'f',
        KeyCode::KeyG => 'g',
        KeyCode::KeyH => 'h',
        KeyCode::KeyI => 'i',
        KeyCode::KeyJ => 'j',
        KeyCode::KeyK => 'k',
        KeyCode::KeyL => 'l',
        KeyCode::KeyM => 'm',
        KeyCode::KeyN => 'n',
        KeyCode::KeyO => 'o',
        KeyCode::KeyP => 'p',
        KeyCode::KeyQ => 'q',
        KeyCode::KeyR => 'r',
        KeyCode::KeyS => 's',
        KeyCode::KeyT => 't',
        KeyCode::KeyU => 'u',
        KeyCode::KeyV => 'v',
        KeyCode::KeyW => 'w',
        KeyCode::KeyX => 'x',
        KeyCode::KeyY => 'y',
        KeyCode::KeyZ => 'z',
        KeyCode::Digit1 => '1',
        KeyCode::Digit2 => '2',
        KeyCode::Digit3 => '3',
        KeyCode::Digit4 => '4',
        KeyCode::Digit5 => '5',
        KeyCode::Digit6 => '6',
        KeyCode::Digit7 => '7',
        KeyCode::Digit8 => '8',
        KeyCode::Digit9 => '9',
        KeyCode::Digit0 => '0',
        KeyCode::Minus => '-',
        KeyCode::Equal => '=',
        KeyCode::BracketLeft => '[',
        KeyCode::BracketRight => ']',
        KeyCode::Semicolon => ';',
        KeyCode::Quote => '\'',
        KeyCode::Comma => ',',
        KeyCode::Period => '.',
        KeyCode::Slash => '/',
        KeyCode::Backslash => '\\',
        KeyCode::Space => ' ',
        _ => return None,
    };
    if shift && ch.is_ascii_lowercase() {
        Some(ch.to_ascii_uppercase())
    } else {
        Some(ch)
    }
}

impl ShellApp {
    fn new(config: WindowConfig, fixture: &'static FixturePage) -> WindowResult<Self> {
        let mut resolver = DnsResolver::new();
        resolver
            .init()
            .map_err(|err| WindowError::Session(err.to_string()))?;
        let mut session = PageSession::with_client(Client::new(resolver));
        let service_workers =
            std::sync::Arc::new(crate::service_worker::ServiceWorkerRegistry::new());
        session.set_service_workers(Some(service_workers.clone()));
        let downloads =
            DownloadManager::new().map_err(|err| WindowError::Session(err.to_string()))?;
        let profile = if config.ephemeral {
            ProfileMode::Ephemeral
        } else {
            ProfileMode::Persistent
        };
        let mut history = HistoryStore::new(profile);
        let history_path = config
            .history_dir
            .as_ref()
            .map(|dir| dir.join("history.postcard"));
        if let Some(path) = &history_path {
            if path.is_file() {
                match std::fs::read(path).map_err(|err| err.to_string()) {
                    Ok(bytes) => {
                        if let Err(err) = history.restore_snapshot(&bytes) {
                            log::warn!("discarding unreadable history snapshot {path:?}: {err}");
                        }
                    }
                    Err(err) => log::warn!("history snapshot read failed {path:?}: {err}"),
                }
            }
        }
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|err| WindowError::Session(err.to_string()))?;
        let downloads_dir = config
            .downloads_dir
            .clone()
            .unwrap_or_else(|| PathBuf::from("."));
        let mut ui = BrowserUi::new();
        ui.add_tab(fixture.url);
        ui.set_url_bar(fixture.url);
        let mut app = Self {
            config,
            fixture,
            frame: render_fixture_frame(fixture)?,
            // Theme background is the slice's white page canvas;
            // the window presents the same value outside the
            // frame so screenshot and window agree.
            background: pack_pixel([255, 255, 255, 255]),
            ui,
            surface_state: None,
            session,
            service_workers,
            history,
            history_path,
            downloads,
            downloads_dir,
            runtime,
            mode: ChromeMode::Normal,
            chrome_text: String::new(),
            modifiers: ModifiersState::empty(),
        };
        app.open_fixture(fixture)?;
        if let Some(sw_url) = app.config.service_worker_url.clone() {
            match app.service_workers.register_script(&sw_url, None) {
                Ok(info) => log::info!(
                    "service worker registered: scope {} state {:?}",
                    info.scope,
                    info.state
                ),
                Err(err) => log::warn!("service worker registration failed: {err}"),
            }
        }
        Ok(app)
    }

    /// The URL the chrome considers current (loaded page, or
    /// the opening fixture before any navigation).
    fn current_url(&self) -> &str {
        self.session.current_url().unwrap_or(self.fixture.url)
    }

    /// Load a corpus fixture as the current page (no fetch),
    /// record it in history, and present its frame.
    fn open_fixture(&mut self, fixture: &'static FixturePage) -> WindowResult<()> {
        self.session
            .load_document(fixture.url, fixture.html)
            .map_err(|err| WindowError::Session(err.to_string()))?;
        self.fixture = fixture;
        self.refresh_frame()?;
        self.record_history();
        let current = self.current_url().to_string();
        self.ui.set_url_bar(&current);
        self.mode = ChromeMode::Normal;
        self.chrome_text.clear();
        Ok(())
    }

    /// Navigate the stored-DOM session to `url` (blocking the
    /// event loop for the fetch — slice-scale pages only),
    /// record history, and present the new frame.
    fn navigate_to(&mut self, url: &str) -> WindowResult<()> {
        self.runtime
            .block_on(self.session.navigate(url))
            .map_err(|err| WindowError::Navigate(err.to_string()))?;
        self.refresh_frame()?;
        self.record_history();
        let current = self.current_url().to_string();
        self.ui.set_url_bar(&current);
        self.mode = ChromeMode::Normal;
        self.chrome_text.clear();
        Ok(())
    }

    fn refresh_frame(&mut self) -> WindowResult<()> {
        let dom = self
            .session
            .dom()
            .ok_or_else(|| WindowError::Session("no page loaded".to_string()))?;
        self.frame = render_dom_frame(dom).map_err(WindowError::from)?;
        Ok(())
    }

    fn record_history(&mut self) {
        let url = self
            .session
            .current_final_url()
            .unwrap_or_else(|| self.current_url())
            .to_string();
        let title = self.session.document_title().unwrap_or_else(|| url.clone());
        self.history.record(url, title, unix_now());
        self.persist_history();
    }

    fn persist_history(&self) {
        let Some(path) = &self.history_path else {
            return;
        };
        match self.history.snapshot() {
            Ok(bytes) => {
                if let Some(parent) = path.parent() {
                    if std::fs::create_dir_all(parent).is_err() {
                        log::warn!("history dir create failed for {path:?}");
                        return;
                    }
                }
                let tmp = PathBuf::from(format!("{}.tmp", path.display()));
                if std::fs::write(&tmp, &bytes).is_ok() {
                    let _ = std::fs::rename(&tmp, path);
                } else {
                    log::warn!("history snapshot write failed for {path:?}");
                }
            }
            Err(err) => log::warn!("history snapshot failed: {err}"),
        }
    }

    /// Focus the URL bar for editing (Cmd/Ctrl+L).
    fn begin_url_bar(&mut self) {
        self.mode = ChromeMode::UrlBar;
        self.chrome_text = self.current_url().to_string();
        self.ui.set_url_bar(&self.chrome_text);
    }

    /// Open find (Cmd/Ctrl+F) keeping any existing query.
    fn begin_find(&mut self) {
        self.mode = ChromeMode::Find;
        self.chrome_text = self.session.find_query().to_string();
    }

    /// Append one typed character to the active editor; find
    /// re-runs live on every keystroke.
    fn type_char(&mut self, ch: char) {
        self.chrome_text.push(ch);
        self.sync_chrome();
    }

    /// Delete one character from the active editor.
    fn backspace(&mut self) {
        self.chrome_text.pop();
        self.sync_chrome();
    }

    fn sync_chrome(&mut self) {
        match self.mode {
            ChromeMode::UrlBar => {
                let text = self.chrome_text.clone();
                self.ui.set_url_bar(&text);
            }
            ChromeMode::Find => {
                let query = self.chrome_text.clone();
                let _ = self.session.find_text(&query);
            }
            ChromeMode::Normal => {}
        }
    }

    /// Enter in the URL bar: load the typed fixture name or
    /// navigate to the typed URL.
    fn submit_url_bar(&mut self) -> WindowResult<()> {
        let text = self.chrome_text.trim().to_string();
        let fixture_name = text
            .strip_prefix("spiral-fixture://")
            .map(|rest| rest.trim_end_matches('/'))
            .unwrap_or(text.as_str());
        if let Some(fixture) = fixture_by_name(fixture_name) {
            return self.open_fixture(fixture);
        }
        self.navigate_to(&text)
    }

    /// Enter in find: cycle matches (forward, or backward
    /// with Shift held).
    fn submit_find(&mut self, forward: bool) {
        if forward {
            let _ = self.session.find_next();
        } else {
            let _ = self.session.find_previous();
        }
        let (current, total) = self.session.find_status();
        log::info!("find: {current} of {total}");
    }

    /// Esc in an editor: abandon editing (find results clear;
    /// the URL bar restores the current URL).
    fn cancel_chrome(&mut self) {
        match self.mode {
            ChromeMode::Find => self.session.clear_find(),
            ChromeMode::UrlBar => {
                let url = self.current_url().to_string();
                self.ui.set_url_bar(&url);
            }
            ChromeMode::Normal => {}
        }
        self.mode = ChromeMode::Normal;
        self.chrome_text.clear();
    }

    /// Download the current page URL (Cmd/Ctrl+D) through the
    /// confined manager into the downloads directory under
    /// the URL's suggested filename.
    fn download_current(&mut self) -> WindowResult<DownloadRecord> {
        let url = self
            .session
            .current_url()
            .ok_or_else(|| WindowError::Download("no page loaded to download".to_string()))?
            .to_string();
        if url.starts_with("spiral-fixture://") {
            return Err(WindowError::Download(format!(
                "fixture page {url} cannot be downloaded"
            )));
        }
        let dest = self.downloads_dir.join(suggested_filename(&url));
        self.runtime
            .block_on(self.downloads.download(&url, &dest))
            .map_err(|err| WindowError::Download(err.to_string()))
    }

    fn request_redraw(&self) {
        if let Some(state) = &self.surface_state {
            state.window.request_redraw();
        }
    }

    /// One pressed key, dispatched by chrome mode. Command
    /// chords (Cmd on macOS, Ctrl elsewhere — winit reports
    /// both bits, either satisfies) work in every mode;
    /// character entry only in UrlBar/Find modes.
    fn on_key_press(&mut self, event_loop: &ActiveEventLoop, physical_key: &PhysicalKey) {
        let PhysicalKey::Code(code) = physical_key else {
            return;
        };
        let command = self.modifiers.super_key() || self.modifiers.control_key();
        let shift = self.modifiers.shift_key();
        match code {
            KeyCode::KeyL if command => self.begin_url_bar(),
            KeyCode::KeyF if command => self.begin_find(),
            KeyCode::KeyD if command => match self.download_current() {
                Ok(record) => log::info!(
                    "downloaded {} ({} bytes) to {}",
                    record.url,
                    record.bytes,
                    record.dest.display()
                ),
                Err(err) => log::error!("download failed: {err}"),
            },
            KeyCode::Escape => {
                if self.mode == ChromeMode::Normal {
                    event_loop.exit();
                } else {
                    self.cancel_chrome();
                }
            }
            KeyCode::Enter | KeyCode::NumpadEnter => match self.mode {
                ChromeMode::UrlBar => {
                    if let Err(err) = self.submit_url_bar() {
                        log::error!("navigation failed: {err}");
                        self.mode = ChromeMode::Normal;
                    }
                    self.request_redraw();
                }
                ChromeMode::Find => self.submit_find(!shift),
                ChromeMode::Normal => {}
            },
            KeyCode::Backspace if self.mode != ChromeMode::Normal => self.backspace(),
            _ if self.mode != ChromeMode::Normal => {
                if let Some(ch) = char_for_code(*code, shift) {
                    self.type_char(ch);
                }
            }
            _ => {}
        }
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
            "windowed shell opened {} ({}, url bar focused: {})",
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
            WindowEvent::ModifiersChanged(modifiers) => {
                self.modifiers = modifiers.state();
            }
            WindowEvent::KeyboardInput { event: key, .. } if key.state == ElementState::Pressed => {
                self.on_key_press(event_loop, &key.physical_key);
            }
            WindowEvent::Resized(_) | WindowEvent::RedrawRequested => {
                self.draw();
            }
            _ => {}
        }
    }
}

/// Open the window presenting `fixture` (or `config.url` when
/// set, M3-02) and run the event loop until the window closes
/// (Esc in Normal mode, or the close button). Must be called
/// from the main thread (winit platform requirement).
pub fn run_window(config: WindowConfig, fixture: &'static FixturePage) -> WindowResult<()> {
    let mut app = ShellApp::new(config, fixture)?;
    if let Some(url) = app.config.url.clone() {
        app.navigate_to(&url)?;
    }
    let event_loop = winit::event_loop::EventLoop::new()
        .map_err(|err| WindowError::EventLoop(err.to_string()))?;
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

    #[test]
    fn char_for_code_maps_letters_digits_and_shift() {
        assert_eq!(char_for_code(KeyCode::KeyA, false), Some('a'));
        assert_eq!(char_for_code(KeyCode::KeyA, true), Some('A'));
        assert_eq!(char_for_code(KeyCode::Slash, false), Some('/'));
        assert_eq!(char_for_code(KeyCode::Digit3, false), Some('3'));
        assert_eq!(char_for_code(KeyCode::Escape, false), None);
        assert_eq!(char_for_code(KeyCode::F5, false), None);
    }

    #[test]
    fn opening_fixture_records_history() {
        let alpha = fixture_by_name("alpha").expect("alpha");
        let app = ShellApp::new(WindowConfig::default(), alpha).expect("shell app");
        assert_eq!(app.current_url(), "spiral-fixture://alpha/");
        let recent = app.history.recent(10);
        assert_eq!(recent.len(), 1);
        assert_eq!(recent[0].url, "spiral-fixture://alpha/");
        assert_eq!(recent[0].title, "Alpha fixture");
    }

    #[test]
    fn find_mode_types_and_cycles_over_the_fixture() {
        let alpha = fixture_by_name("alpha").expect("alpha");
        let mut app = ShellApp::new(WindowConfig::default(), alpha).expect("shell app");
        app.begin_find();
        for ch in "alpha".chars() {
            app.type_char(ch);
        }
        let (current, total) = app.session.find_status();
        assert!(total >= 2, "fixture mentions alpha repeatedly, got {total}");
        assert_eq!(current, 1);
        app.submit_find(true);
        assert_eq!(app.session.find_status().0, 2);
        app.cancel_chrome();
        assert_eq!(app.session.find_status(), (0, 0));
        assert_eq!(app.mode, ChromeMode::Normal);
    }

    #[test]
    fn url_bar_submit_loads_named_fixture_and_records_it() {
        let alpha = fixture_by_name("alpha").expect("alpha");
        let mut app = ShellApp::new(WindowConfig::default(), alpha).expect("shell app");
        app.begin_url_bar();
        app.chrome_text = "beta".to_string();
        app.submit_url_bar().expect("submit beta");
        assert_eq!(app.current_url(), "spiral-fixture://beta/");
        let recent = app.history.recent(10);
        assert_eq!(recent.len(), 2);
        assert_eq!(recent[0].url, "spiral-fixture://beta/");
        assert_eq!(app.mode, ChromeMode::Normal);
    }

    #[test]
    fn url_bar_cancel_restores_current_url() {
        let alpha = fixture_by_name("alpha").expect("alpha");
        let mut app = ShellApp::new(WindowConfig::default(), alpha).expect("shell app");
        app.begin_url_bar();
        app.type_char('x');
        app.cancel_chrome();
        assert_eq!(app.ui.url_bar(), "spiral-fixture://alpha/");
    }

    #[test]
    fn history_persists_to_the_profile_dir_and_reloads() {
        let dir = std::env::temp_dir().join(format!("spiral-m302-profile-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let alpha = fixture_by_name("alpha").expect("alpha");
        let config = WindowConfig {
            history_dir: Some(dir.clone()),
            ..WindowConfig::default()
        };
        let app = ShellApp::new(config, alpha).expect("first open");
        assert!(dir.join("history.postcard").is_file());
        drop(app);
        let config = WindowConfig {
            history_dir: Some(dir.clone()),
            ..WindowConfig::default()
        };
        let reopened =
            ShellApp::new(config, fixture_by_name("beta").expect("beta")).expect("reopen");
        // Beta (just opened) plus the restored alpha entry.
        let urls: Vec<String> = reopened
            .history
            .recent(10)
            .iter()
            .map(|entry| entry.url.clone())
            .collect();
        assert!(
            urls.contains(&"spiral-fixture://alpha/".to_string()),
            "{urls:?}"
        );
        assert!(
            urls.contains(&"spiral-fixture://beta/".to_string()),
            "{urls:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ephemeral_profile_never_writes_history_to_disk() {
        let dir =
            std::env::temp_dir().join(format!("spiral-m302-ephemeral-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let alpha = fixture_by_name("alpha").expect("alpha");
        let config = WindowConfig {
            history_dir: Some(dir.clone()),
            ephemeral: true,
            ..WindowConfig::default()
        };
        let app = ShellApp::new(config, alpha).expect("ephemeral open");
        assert_eq!(app.history.len(), 1, "in-memory only");
        assert!(!dir.join("history.postcard").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn navigate_to_loopback_records_title_and_history() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        let html = "<html><head><title>Loopback Page</title></head>\
                    <body><p>findable content</p></body></html>";
        let body = html.as_bytes();
        let mut response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .into_bytes();
        response.extend_from_slice(body);
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind loopback");
        let port = listener.local_addr().expect("addr").port();
        std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0u8; 8192];
                let _ = stream.read(&mut buf);
                let _ = stream.write_all(&response);
                let _ = stream.flush();
            }
        });
        let alpha = fixture_by_name("alpha").expect("alpha");
        let mut app = ShellApp::new(WindowConfig::default(), alpha).expect("shell app");
        let url = format!("http://127.0.0.1:{port}/");
        app.navigate_to(&url).expect("navigate loopback");
        assert_eq!(
            app.session.document_title().as_deref(),
            Some("Loopback Page")
        );
        assert_eq!(app.history.recent(1)[0].url, url);
        assert_eq!(app.history.recent(1)[0].title, "Loopback Page");
        // Find runs over the navigated DOM.
        assert_eq!(app.session.find_text("findable").expect("find"), (1, 1));
    }

    #[test]
    fn download_current_refuses_fixture_pages() {
        let alpha = fixture_by_name("alpha").expect("alpha");
        let mut app = ShellApp::new(WindowConfig::default(), alpha).expect("shell app");
        match app.download_current() {
            Err(WindowError::Download(message)) => {
                assert!(message.contains("fixture"), "{message}");
            }
            other => panic!("expected fixture download refusal, got {other:?}"),
        }
    }
}
