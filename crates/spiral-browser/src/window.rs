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
//! M3-02 adds the browsing plumbing on this shell: navigation
//! from the URL bar, find-in-page (Cmd/Ctrl+F), downloads of
//! the current page (Cmd/Ctrl+D; never overwriting, policy
//! matched to navigation, M3-21), and profile-partitioned
//! history (`HistoryStore`). A load that fails, or that brings
//! a file, shows a page the browser writes itself (M3-59), and
//! Cmd/Ctrl+R loads the address again. M3-19 moves untrusted pages out
//! of this process: network navigations are fetched, parsed,
//! laid out and painted by per-site renderer processes, and
//! find/history read what those renderers report over IPC; the
//! shell's own `PageSession` serves trusted surfaces only
//! (fixtures, `about:`) and never sees network bytes.
//! A page that wants to reach the local network or this computer
//! raises a permission prompt over the page (M3-34).
//! Everything stateful is a plain method on `ShellApp` so it
//! tests headlessly — the loop itself is manual-only, as in
//! M3-01, and CI gates the identical pixels and state.

use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use spiral_core::{validate_frame_rgba, BrowserToRenderer, IPCMessage, RendererToBrowser, TabId};
use spiral_render::{encode_png, Rgba, SoftwareRenderer};
use spiral_storage::{HistoryStore, ProfileMode};
use spiral_ui::BrowserUi;
use thiserror::Error;
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ElementState, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow};
use winit::keyboard::{Key, KeyCode, ModifiersState, PhysicalKey};
use winit::window::{CursorIcon, Window, WindowAttributes, WindowId};

use crate::downloads::{
    default_downloads_dir, suggested_filename, DownloadCancel, DownloadError, DownloadManager,
    DownloadProgress, DownloadRecord, DownloadResult, DownloadState,
};
use crate::error_page::{failure_page, DownloadOffer};
use crate::local_network::{LocalNetworkAccess, PermissionPrompt, PromptAnswer, SavedPermission};
use crate::mcp::{
    last_navigation_error, McpBridge, McpServerConfig, McpSessionError, McpTransport, PageSession,
    PendingApproval, RunningMcpServer,
};
use crate::renderer_host::{
    classify_url, EnsureOutcome, IsolationClass, RendererFailureKind, RendererHost,
};
use crate::slice::{
    collect_inline_page_stylesheet, collect_page_stylesheet, load_page_images_from_dom,
    render_dom_frame_view, render_html_frame, PageView, RenderImages, SliceError,
};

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
    #[error("mcp: {0}")]
    Mcp(#[from] McpSessionError),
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
    /// Directory downloads land in: this value, else
    /// `<home>/Downloads` (`default_downloads_dir`), else
    /// downloads are refused. Never the working directory.
    pub downloads_dir: Option<PathBuf>,
    /// Host-worker navigation timeouts (M3-87): the
    /// production default bounds each phase at 30 seconds;
    /// tests shorten the phases to drive the real worker
    /// through its timeout paths without real-time waits.
    pub navigation_timeouts: NavigationTimeouts,
    /// Start the browser's agent (MCP) server alongside the
    /// window (M3-61). `None` (the default) keeps it off.
    pub mcp: Option<McpServerConfig>,
}

/// Per-phase timeouts for the window host worker's
/// navigation drives (M3-87, ADR 0050): how long each phase
/// may take before the worker gives up on it. The phases
/// are sequential and separately bounded — a click answer,
/// then (for a link click) a navigation's first frame, then
/// its settle — so no phase's bound can preempt a later
/// phase's budget.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NavigationTimeouts {
    /// Bound on awaiting a click's answer (the link
    /// verdict) before the click is answered as a miss.
    pub click_answer: Duration,
    /// Bound on awaiting a navigation hop's first frame.
    pub first_frame: Duration,
    /// Bound on awaiting settle after a first frame.
    pub settle: Duration,
}

impl Default for NavigationTimeouts {
    fn default() -> Self {
        Self {
            click_answer: Duration::from_secs(30),
            first_frame: Duration::from_secs(30),
            settle: Duration::from_secs(30),
        }
    }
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
            navigation_timeouts: NavigationTimeouts::default(),
            mcp: None,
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

/// Blit a frame scaled (nearest-neighbour) to fill the
/// whole output buffer (M3-53 round 1): frames shrunk by
/// the protocol byte cap still cover a large window
/// instead of leaving background strips. Pure and
/// headless-testable like [`blit_frame`].
pub fn blit_frame_scaled(
    frame: &[Rgba],
    frame_w: u32,
    frame_h: u32,
    out: &mut [u32],
    out_w: u32,
    out_h: u32,
    background: u32,
) {
    if frame_w == 0 || frame_h == 0 || out_w == 0 || out_h == 0 || frame.is_empty() {
        out.fill(background);
        return;
    }
    let out_stride = out_w as usize;
    for y in 0..out_h as usize {
        let src_y = (y * frame_h as usize) / out_h as usize;
        let src_row = src_y * frame_w as usize;
        let dst_row = y * out_stride;
        for x in 0..out_w as usize {
            let src_x = (x * frame_w as usize) / out_w as usize;
            out[dst_row + x] = pack_pixel(frame[src_row + src_x]);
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

/// Which pipeline produced the currently presented page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PageKind {
    /// Trusted in-process surface (fixture corpus, `about:`):
    /// parsed and rendered by the shell's own session.
    Fixture,
    /// Untrusted web page: fetched, parsed, laid out and painted
    /// by a per-site renderer process (M3-19); the shell only
    /// presents the returned pixels.
    Remote,
}

/// The shell's single tab identity in the renderer host.
const SHELL_TAB_ID: TabId = TabId(1);

/// Logical pixels per line scroll step (wheel notch or
/// arrow key), M3-53.
const LINE_SCROLL: f32 = 48.0;

/// Fail-closed click initiator (M3-54 round 2): a
/// syntactically valid URL on a reserved suffix no real
/// target can share a site with, used when the browser
/// cannot establish the shown document's origin.
const CROSS_SITE_INITIATOR: &str = "http://initiator.invalid/";

/// Height of the chrome status strip at the window's
/// bottom edge (logical pixels, M3-54): back/forward/
/// reload zones plus the hovered link's destination.
const STATUS_HEIGHT: f32 = 28.0;
/// Directory under the profile that renderers may read and write
/// (their HSTS store). History and permissions stay outside it: a
/// compromised renderer must not read or forge them.
const RENDERER_PROFILE_SUBDIR: &str = "renderer";

/// Give renderers their own directory under `profile`, moving in an
/// HSTS store written before the split.
fn renderer_profile_dir(profile: &Path) -> PathBuf {
    let dir = profile.join(RENDERER_PROFILE_SUBDIR);
    let (old, new) = (profile.join("hsts.txt"), dir.join("hsts.txt"));
    if old.is_file() && !new.exists() {
        let moved = std::fs::create_dir_all(&dir).and_then(|()| std::fs::rename(&old, &new));
        if let Err(err) = moved {
            log::warn!("HSTS store not moved to {new:?}: {err}");
        }
    }
    dir
}

/// Height in pixels of the permission prompt strip.
const PROMPT_HEIGHT: u32 = 88;

/// Space around the prompt's text, in pixels.
const PROMPT_MARGIN: u32 = 10;

/// Whole-number enlargement of the 5x7 bitmap font.
const PROMPT_SCALE: u32 = 2;

/// How long a prompt must have been on screen before a key answers
/// it, so typing that was already under way cannot.
const PROMPT_ARM_DELAY: Duration = Duration::from_millis(750);

/// Longest origin shown in a prompt; the end is kept, because that
/// is the part that identifies the site.
const PROMPT_ORIGIN_CHARS: usize = 64;

/// The approval prompt frame wraps parameters at this many
/// printable characters, so the frame fits the default window.
const APPROVAL_LINE_CHARS: usize = 72;

/// Most lines an approval prompt may draw before it refuses to
/// present the request: an operator must not be shown a
/// truncated action, and rendering an unbounded payload would
/// turn a long parameter string into a memory spike.
const MAX_APPROVAL_LINES: usize = 22;

/// A permission prompt as the user sees it.
struct ShownPrompt {
    prompt: PermissionPrompt,
    since: Instant,
    frame: SoftwareRenderer,
}

/// The saved-permissions view as the user sees it (M3-36).
struct ShownPermissions {
    /// The selected row in `rows`.
    selected: usize,
    /// The rows shown, in [`LocalNetworkAccess::saved_permissions`]
    /// order.
    rows: Vec<SavedPermission>,
    frame: SoftwareRenderer,
}

/// An agent approval request as the user sees it (M3-61).
struct ShownApproval {
    approval: PendingApproval,
    since: Instant,
    frame: SoftwareRenderer,
}

/// Escape text for the bitmap prompt font: printable ASCII as
/// is, everything else as a visible `\uXXXX` escape so the exact
/// parameter value is still readable and nothing is silently
/// dropped or misdrawn.
fn prompt_escape(text: &str) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        if (' '..='~').contains(&ch) {
            out.push(ch);
        } else {
            let code = ch as u32;
            if code <= 0xFFFF {
                let _ = write!(out, "\\u{code:04x}");
            } else {
                let _ = write!(out, "\\U{code:08x}");
            }
        }
    }
    out
}

fn wrap_prompt_line(text: &str, width: usize, out: &mut Vec<String>) {
    if text.is_empty() {
        out.push(String::new());
        return;
    }
    let mut chars = text.chars();
    loop {
        let chunk: String = chars.by_ref().take(width).collect();
        if chunk.is_empty() {
            break;
        }
        out.push(chunk);
        if chars.clone().next().is_none() {
            break;
        }
    }
}

/// The lines an approval prompt shows (M3-61): the exact action
/// and the exact parameters, wrapped so they fit, plus the key
/// legend. Over-long parameters refuse the prompt rather than
/// showing a shortened action.
fn approval_prompt_lines(approval: &PendingApproval) -> Result<Vec<String>, String> {
    let tool = prompt_escape(&approval.tool);
    let params = prompt_escape(
        &serde_json::to_string(&approval.parameters)
            .unwrap_or_else(|_| approval.parameters.to_string()),
    );
    let mut lines = Vec::new();
    wrap_prompt_line(
        &format!("Agent asks to run: {tool}"),
        APPROVAL_LINE_CHARS,
        &mut lines,
    );
    lines.push("parameters:".to_string());
    wrap_prompt_line(&params, APPROVAL_LINE_CHARS, &mut lines);
    if lines.len() + 1 > MAX_APPROVAL_LINES {
        return Err(format!(
            "parameters need {} lines, over the {} line prompt limit",
            lines.len(),
            MAX_APPROVAL_LINES - 1
        ));
    }
    lines.push("Y: allow    N: block    Esc: refuse".to_string());
    Ok(lines)
}

/// Draw the agent approval prompt with the same chrome bitmap
/// font as the Local Network Access prompt (M3-61): exact action
/// and parameters, then the allow/block/refuse legend.
fn render_approval_prompt(approval: &PendingApproval) -> Result<SoftwareRenderer, String> {
    use spiral_render::font::{glyph_for_char, GLYPH_ADVANCE, GLYPH_HEIGHT};
    const INK: Rgba = [0, 0, 0, 255];
    let lines = approval_prompt_lines(approval)?;
    let line_step = (GLYPH_HEIGHT + 5) * PROMPT_SCALE;
    let height = PROMPT_MARGIN * 2 + lines.len() as u32 * line_step;
    let columns = lines
        .iter()
        .map(|line| line.chars().count())
        .max()
        .unwrap_or(0);
    let width = PROMPT_MARGIN * 2 + columns as u32 * GLYPH_ADVANCE * PROMPT_SCALE;
    let mut pixels = vec![[255, 255, 255, 255]; (width * height) as usize];
    pixels[(width * (height - 2)) as usize..].fill(INK);
    for (row, line) in lines.iter().enumerate() {
        let top = PROMPT_MARGIN + row as u32 * line_step;
        for (column, ch) in line.chars().enumerate() {
            let left = PROMPT_MARGIN + column as u32 * GLYPH_ADVANCE * PROMPT_SCALE;
            for (x, bits) in glyph_for_char(ch).into_iter().enumerate() {
                for y in (0..GLYPH_HEIGHT).filter(|y| bits >> y & 1 == 1) {
                    for dy in 0..PROMPT_SCALE {
                        let start =
                            (top + y * PROMPT_SCALE + dy) * width + left + x as u32 * PROMPT_SCALE;
                        pixels[start as usize..(start + PROMPT_SCALE) as usize].fill(INK);
                    }
                }
            }
        }
    }
    SoftwareRenderer::from_pixels(width, height, pixels).map_err(|err| err.to_string())
}

/// Draw `prompt` as browser chrome: three lines of the bitmap font
/// at [`PROMPT_SCALE`]. Drawn directly, not through the page
/// pipeline, so markup in an origin means nothing here.
fn render_prompt(prompt: &PermissionPrompt) -> WindowResult<SoftwareRenderer> {
    use spiral_render::font::{glyph_for_char, GLYPH_ADVANCE, GLYPH_HEIGHT};
    const INK: Rgba = [0, 0, 0, 255];
    let excess = prompt.origin.len().saturating_sub(PROMPT_ORIGIN_CHARS);
    // Parsed URL origins are ASCII, so any index is a boundary.
    let origin = prompt.origin.get(excess..).unwrap_or_default();
    let lines = [
        format!("{}{origin}", if excess > 0 { "..." } else { "" }),
        format!("wants to {}.", prompt.permission.description()),
        "Y: allow    N: block    Esc: not now".to_string(),
    ];
    let columns = lines.iter().map(|line| line.chars().count()).max();
    let width = PROMPT_MARGIN * 2 + columns.unwrap_or(0) as u32 * GLYPH_ADVANCE * PROMPT_SCALE;
    let mut pixels = vec![[255, 255, 255, 255]; (width * PROMPT_HEIGHT) as usize];
    // A rule along the bottom separates the prompt from the page.
    pixels[(width * (PROMPT_HEIGHT - 2)) as usize..].fill(INK);
    for (row, line) in lines.iter().enumerate() {
        let top = PROMPT_MARGIN + row as u32 * (GLYPH_HEIGHT + 5) * PROMPT_SCALE;
        for (column, ch) in line.chars().enumerate() {
            let left = PROMPT_MARGIN + column as u32 * GLYPH_ADVANCE * PROMPT_SCALE;
            // The font table holds columns, least significant bit
            // at the top.
            for (x, bits) in glyph_for_char(ch).into_iter().enumerate() {
                for y in (0..GLYPH_HEIGHT).filter(|y| bits >> y & 1 == 1) {
                    for dy in 0..PROMPT_SCALE {
                        let start =
                            (top + y * PROMPT_SCALE + dy) * width + left + x as u32 * PROMPT_SCALE;
                        pixels[start as usize..(start + PROMPT_SCALE) as usize].fill(INK);
                    }
                }
            }
        }
    }
    SoftwareRenderer::from_pixels(width, PROMPT_HEIGHT, pixels)
        .map_err(|err| WindowError::Session(err.to_string()))
}

/// Characters of an origin shown in the permissions view; the end
/// is kept, because that is the part that identifies the site.
const PERMISSIONS_ORIGIN_CHARS: usize = 48;

/// Draw the saved-permissions view with the same chrome bitmap
/// font as the permission prompt (M3-36): one row per saved
/// answer with the selected row marked, then the key legend.
/// Drawn directly, not through the page pipeline, so markup in
/// an origin means nothing here.
fn render_permissions_view(
    rows: &[SavedPermission],
    selected: usize,
) -> WindowResult<SoftwareRenderer> {
    use spiral_render::font::{glyph_for_char, GLYPH_ADVANCE, GLYPH_HEIGHT};
    const INK: Rgba = [0, 0, 0, 255];
    let mut lines: Vec<String> = vec!["Site permissions".to_string()];
    if rows.is_empty() {
        lines.push("No saved permissions.".to_string());
    } else {
        for (index, row) in rows.iter().enumerate() {
            let marker = if index == selected { ">" } else { " " };
            let verdict = if row.allowed { "allow" } else { "block" };
            let excess = row.origin.len().saturating_sub(PERMISSIONS_ORIGIN_CHARS);
            // Saved origins are https URLs, normally ASCII; a
            // hand-edited file that is not still cannot panic
            // the slice (`get` returns None on a non-boundary).
            let origin = row.origin.get(excess..).unwrap_or_default();
            lines.push(format!(
                "{marker} {verdict} {} {}{origin}",
                row.permission,
                if excess > 0 { "..." } else { "" }
            ));
        }
    }
    lines.push("Up/Dn: select  Space: flip  Del: reset  Esc: close".to_string());
    let line_step = (GLYPH_HEIGHT + 5) * PROMPT_SCALE;
    let height = PROMPT_MARGIN * 2 + lines.len() as u32 * line_step;
    let columns = lines
        .iter()
        .map(|line| line.chars().count())
        .max()
        .unwrap_or(0);
    let width = PROMPT_MARGIN * 2 + columns as u32 * GLYPH_ADVANCE * PROMPT_SCALE;
    let mut pixels = vec![[255, 255, 255, 255]; (width * height) as usize];
    // A rule along the bottom separates the view from the page.
    pixels[(width * (height - 2)) as usize..].fill(INK);
    for (row, line) in lines.iter().enumerate() {
        let top = PROMPT_MARGIN + row as u32 * line_step;
        for (column, ch) in line.chars().enumerate() {
            let left = PROMPT_MARGIN + column as u32 * GLYPH_ADVANCE * PROMPT_SCALE;
            // The font table holds columns, least significant bit
            // at the top.
            for (x, bits) in glyph_for_char(ch).into_iter().enumerate() {
                for y in (0..GLYPH_HEIGHT).filter(|y| bits >> y & 1 == 1) {
                    for dy in 0..PROMPT_SCALE {
                        let start =
                            (top + y * PROMPT_SCALE + dy) * width + left + x as u32 * PROMPT_SCALE;
                        pixels[start as usize..(start + PROMPT_SCALE) as usize].fill(INK);
                    }
                }
            }
        }
    }
    SoftwareRenderer::from_pixels(width, height, pixels)
        .map_err(|err| WindowError::Session(err.to_string()))
}

/// Cache key for the rendered status strip (M3-54, M3-60):
/// status text, back/forward availability, loading state, viewport triple.
type StatusCacheKey = (
    String,
    bool,
    bool,
    bool,
    bool,
    Option<String>,
    (f32, f32, f32),
);

/// One back/forward stack entry (M3-54): where the entry
/// landed, who started it, and the scroll offset to
/// restore when returning to it.
#[derive(Debug, Clone)]
struct HistoryEntry {
    url: String,
    initiator: Option<String>,
    scroll_y: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CrashKind {
    ProcessStopped,
    CrashLoop,
}

impl CrashKind {
    fn from_host(kind: RendererFailureKind) -> Self {
        match kind {
            RendererFailureKind::ProcessStopped => Self::ProcessStopped,
            RendererFailureKind::CrashLoop => Self::CrashLoop,
        }
    }
}

/// A frame-channel failure (M3-54 round 4): navigation
/// failures as before, or a click outcome carrying the
/// browser-validated URL/initiator when (and only when)
/// the click passed validation and a navigation was
/// attempted — refused/missed clicks carry neither, so
/// nothing renderer-proposed can become a reload target.
enum FrameFailure {
    Navigation(McpSessionError),
    Crash {
        kind: CrashKind,
        error: McpSessionError,
    },
    Click {
        error: McpSessionError,
        crash: Option<CrashKind>,
        url: Option<String>,
        initiator: Option<String>,
    },
}

type FrameResult = Result<PresentedFrame, FrameFailure>;

/// A finished remote frame handed back by a navigation worker.
#[derive(Clone)]
struct PresentedFrame {
    url: String,
    title: String,
    width: u32,
    height: u32,
    rgba: Vec<u8>,
    /// Full laid-out page height in logical pixels
    /// (M3-53), as reported by the renderer.
    page_height: f32,
    /// Scroll offset (logical pixels) this frame was
    /// painted at (M3-53).
    scroll_y: f32,
    /// Browser-recorded initiator for this navigation
    /// (M3-54 round 2): set by the host worker from its
    /// own records, never from renderer claims. `None`
    /// for view/find repaints and typed navigations.
    initiator: Option<String>,
    /// Browser-recorded requested URL for this navigation
    /// (round 2): the address the browser asked for,
    /// distinct from the renderer's claimed final `url`.
    requested_url: Option<String>,
}

/// Tag bit marking scroll/resize view replies on the
/// frame channel (M3-53 round 2): the remaining bits
/// carry the navigation generation the request was
/// dispatched under, so a late reply for a superseded
/// page is dropped instead of painting over it.
const VIEW_TAG: u64 = 1 << 63;
/// Frame-channel tag bit marking a navigation's early
/// first-paint frame (M3-87, ADR 0050): the remaining bits
/// carry the navigation generation, so the shell adopts it
/// as that navigation's page while the navigation stays
/// marked in flight until settle.
const EARLY_TAG: u64 = 1 << 62;
/// Frame-channel tag bit marking a navigation's settled
/// repaint frame (M3-87): adopted like a pump repaint for
/// the still-pending generation; the navigation's own
/// result (plain generation) clears the in-flight state.
const SETTLED_TAG: u64 = 1 << 61;
/// Frame-channel tag for find repaint frames (round 2
/// suggestion): adopted under the same guards as view
/// frames but never counted against outstanding view
/// requests.
const FIND_GENERATION: u64 = u64::MAX - 1;
/// Frame-channel tag for background renderer-crash notices (M3-60).
const CRASH_GENERATION: u64 = u64::MAX - 2;
/// Frame-channel tag for retained-loop pump repaints
/// (M3-71): adopted like find repaints (never counted
/// against outstanding view requests) under the
/// presented-page guards, and — like click repaints —
/// during a click exchange that started after the pump
/// was queued (see the `PUMP_GENERATION` arm in
/// `poll_frames`).
const PUMP_GENERATION: u64 = u64::MAX - 3;
/// Frame-channel tag for click-listener repaints forwarded
/// ahead of a click's own generation result (M3-71):
/// tagged separately from pump replies because the click
/// exchange still holds `navigation_in_flight` when the
/// repaint lands, and gating it on that flag would discard
/// the listener's mutation with no later pump to recover it.
const CLICK_REPAINT_GENERATION: u64 = u64::MAX - 4;

/// Commands from the shell to its renderer-host worker thread.
enum HostCommand {
    /// Fetch/render `url` in the site's renderer process; the
    /// result is posted on the frame channel.
    Navigate {
        generation: u64,
        url: String,
        /// Logical viewport `(width, height, scale)`.
        viewport: (f32, f32, f32),
        /// Page that started this navigation, if any
        /// (M3-54: typed = None, link/history = recorded).
        initiator: Option<String>,
    },
    /// A pointer click at viewport-logical `(x, y)` (M3-54);
    /// the reply frame (or `NoMatch` miss) is posted tagged
    /// with `generation`.
    Click {
        generation: u64,
        x: f32,
        y: f32,
        viewport: (f32, f32, f32),
    },
    /// One retained-event-loop pump step for the presented
    /// page (M3-71): the renderer fires due timers under its
    /// deadline and answers with a repainted frame when the
    /// page changed (posted on the frame channel), or a bare
    /// completion when nothing ran.
    Pump,
    /// Pointer hover at viewport-logical `(x, y)` (M3-54);
    /// the answer rides the hover channel, not frames.
    Hover { x: f32, y: f32 },
    /// Scroll the presented page to `scroll_y` (logical
    /// pixels); the reply frame is posted tagged with
    /// `generation` (`VIEW_TAG | nav generation`).
    Scroll { scroll_y: f32, generation: u64 },
    /// Resize the viewport (logical size + display scale);
    /// the reply frame is posted tagged with `generation`.
    Resize {
        width: f32,
        height: f32,
        scale: f32,
        generation: u64,
    },
    /// The shell now shows a trusted page of its own: the remote
    /// page it left may no longer connect or ask (fire-and-forget).
    LeavePage,
    /// One find round-trip; the reply channel yields the
    /// renderer-reported `(current, total)` status.
    Find {
        msg: IPCMessage,
        request_id: u64,
        reply: std::sync::mpsc::Sender<Option<(usize, usize)>>,
    },
    /// Clear the renderer page's find state (fire-and-forget).
    FindClear,
    /// Ask how many renderer processes are live.
    Count {
        reply: std::sync::mpsc::Sender<usize>,
    },
    /// Ask for the OS PIDs of all live renderer processes (M3-60).
    Pids {
        reply: std::sync::mpsc::Sender<Vec<u32>>,
    },
    /// Stop an unresponsive navigation/page immediately (M3-60).
    Stop,
    /// One form-field interaction (M3-55): the message is a
    /// `FieldClick`/`FieldText`/`FieldKey` envelope; the
    /// reply carries the resulting focus state, a repaint
    /// frame if any, or `submitting: true` when a validated
    /// submission is now running interruptibly on `generation`.
    Field {
        message: IPCMessage,
        scroll_y: f32,
        viewport: (f32, f32, f32),
        generation: u64,
        reply: std::sync::mpsc::Sender<FieldReply>,
    },
}

/// Reply to one `HostCommand::Field` exchange.
struct FieldReply {
    /// The field handled the input (vs not a control at all).
    handled: bool,
    /// A field holds focus in the renderer afterwards.
    focused: bool,
    /// Repaint frame of the presented page, if any.
    frame: Option<PresentedFrame>,
    /// Whether a validated form submission is now in flight
    /// on the frame channel under `generation`.
    submitting: bool,
    /// Presented renderer died during the exchange (M3-60).
    crashed: Option<(CrashKind, McpSessionError)>,
}

/// Locate the `spiral-renderer` binary for this executable.
///
/// `SPIRAL_RENDERER_PATH`, when set, is authoritative. Otherwise
/// walk the executable directory's ancestors: a shipped binary
/// finds the renderer beside it immediately, while a test
/// binary nested under `target/debug/build/<pkg>/<hash>/out/`
/// (or `deps/`) reaches `target/debug/spiral-renderer` a few
/// levels up.
fn renderer_program_path() -> PathBuf {
    if let Ok(override_path) = std::env::var("SPIRAL_RENDERER_PATH") {
        if !override_path.is_empty() {
            return PathBuf::from(override_path);
        }
    }
    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("spiral-browser"));
    let dir = exe
        .parent()
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    let name = if cfg!(windows) {
        "spiral-renderer.exe"
    } else {
        "spiral-renderer"
    };
    for ancestor in dir.ancestors() {
        let candidate = ancestor.join(name);
        if candidate.is_file() {
            return candidate;
        }
    }
    dir.join(name)
}

/// Validate and adopt a renderer's RGBA payload as the presented
/// frame. The renderer is untrusted: dimensions and payload
/// length are checked exactly before any allocation is kept.
fn frame_to_renderer(
    width: u32,
    height: u32,
    rgba: &[u8],
) -> std::result::Result<SoftwareRenderer, String> {
    validate_frame_rgba(width, height, rgba)?;
    let pixels: Vec<Rgba> = rgba.as_chunks::<4>().0.to_vec();
    SoftwareRenderer::from_pixels(width, height, pixels).map_err(|err| err.to_string())
}

/// Per-shell renderer socket directory. Unique per `ShellApp`
/// (not just per process) so concurrent shells/tests never
/// collide on the same `sr-<pid>-<counter>.sock` names.
fn renderer_runtime_dir() -> PathBuf {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    std::env::temp_dir().join(format!("spiral-shell-{}-{seq}", std::process::id()))
}

/// Host worker thread body: owns the `RendererHost` and a
/// current-thread runtime, serving shell commands sequentially
/// until the command channel closes (shell dropped), then
/// shutting the host down so no renderer outlives the shell.
/// Sequential serving is deliberate: transports are
/// runtime-bound, so the host must never migrate between
/// runtimes, and the renderer only speaks when spoken to.
#[allow(clippy::too_many_arguments)]
fn host_worker(
    cmd_rx: tokio::sync::mpsc::UnboundedReceiver<HostCommand>,
    frame_tx: std::sync::mpsc::Sender<(u64, FrameResult)>,
    hover_tx: std::sync::mpsc::Sender<Option<String>>,
    profile_dir: Option<PathBuf>,
    storage_root: Option<PathBuf>,
    permissions: LocalNetworkAccess,
    cookie_store: std::sync::Arc<dyn spiral_network::CookieStore>,
    navigation_timeouts: NavigationTimeouts,
    profile: ProfileMode,
) {
    let mut host = match RendererHost::new(
        renderer_program_path(),
        renderer_runtime_dir(),
        crate::renderer_host::shared_trusted_hosts(),
        profile_dir,
    ) {
        Ok(host) => host,
        Err(err) => {
            let _ = frame_tx.send((
                0,
                Err(FrameFailure::Navigation(worker_error(
                    "renderer host unavailable",
                    &err,
                ))),
            ));
            return;
        }
    };
    host.set_local_network_access(permissions);
    host.set_cookie_store(cookie_store);
    host.set_storage_profile(profile);
    host.set_storage_profile_root(storage_root);
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(err) => {
            let _ = frame_tx.send((
                0,
                Err(FrameFailure::Navigation(worker_error(
                    "renderer runtime",
                    &err,
                ))),
            ));
            return;
        }
    };
    runtime.block_on(host_command_loop(
        host,
        cmd_rx,
        frame_tx,
        hover_tx,
        navigation_timeouts,
    ));
}

/// A failure on this side of the renderer, with no reason the user
/// could act on.
fn worker_error(context: &str, err: &dyn std::fmt::Display) -> McpSessionError {
    McpSessionError::Network(format!("{context}: {err}"))
}

fn frame_failure_from_host(host: &mut RendererHost, err: McpSessionError) -> FrameFailure {
    match host.take_last_failure_kind() {
        Some(kind) => FrameFailure::Crash {
            kind: CrashKind::from_host(kind),
            error: err,
        },
        None => FrameFailure::Navigation(err),
    }
}

fn take_presented_crash(
    host: &mut RendererHost,
    last_site: &mut Option<String>,
    presented_url: &mut Option<String>,
) -> Option<(CrashKind, McpSessionError)> {
    let died = host.take_dead_renderers();
    if let Some(site) = last_site.as_deref() {
        if died.iter().any(|s| s == site) {
            let kind = host
                .take_last_failure_kind()
                .map(CrashKind::from_host)
                .unwrap_or(CrashKind::ProcessStopped);
            *last_site = None;
            *presented_url = None;
            return Some((
                kind,
                McpSessionError::Network("renderer process crashed".to_string()),
            ));
        }
    }
    None
}

fn notify_if_presented_crashed(
    host: &mut RendererHost,
    last_site: &mut Option<String>,
    presented_url: &mut Option<String>,
    frame_tx: &std::sync::mpsc::Sender<(u64, FrameResult)>,
) {
    if let Some((kind, error)) = take_presented_crash(host, last_site, presented_url) {
        let _ = frame_tx.send((CRASH_GENERATION, Err(FrameFailure::Crash { kind, error })));
    }
}

enum Interruptible<T> {
    Done(T),
    Stopped,
    LeftPage,
    Disconnected,
}

async fn run_interruptible<F, T>(
    fut: F,
    cmd_rx: &mut tokio::sync::mpsc::UnboundedReceiver<HostCommand>,
    buffered: &mut std::collections::VecDeque<HostCommand>,
) -> Interruptible<T>
where
    F: std::future::Future<Output = T>,
{
    tokio::pin!(fut);
    loop {
        tokio::select! {
            res = &mut fut => return Interruptible::Done(res),
            cmd = cmd_rx.recv() => match cmd {
                Some(HostCommand::Stop) => return Interruptible::Stopped,
                Some(HostCommand::LeavePage) => return Interruptible::LeftPage,
                Some(other) => buffered.push_back(other),
                None => return Interruptible::Disconnected,
            }
        }
    }
}

async fn host_command_loop(
    mut host: RendererHost,
    mut cmd_rx: tokio::sync::mpsc::UnboundedReceiver<HostCommand>,
    frame_tx: std::sync::mpsc::Sender<(u64, FrameResult)>,
    hover_tx: std::sync::mpsc::Sender<Option<String>>,
    navigation_timeouts: NavigationTimeouts,
) {
    let mut last_site: Option<String> = None;
    let mut presented_url: Option<String> = None;
    let mut buffered: std::collections::VecDeque<HostCommand> = std::collections::VecDeque::new();
    let mut tick = tokio::time::interval(Duration::from_millis(250));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        let cmd = if let Some(cmd) = buffered.pop_front() {
            cmd
        } else {
            tokio::select! {
                _ = tick.tick() => {
                    let _ = host.prune_dead_renderers().await;
                    let _ = host.reap_idle_renderers().await;
                    notify_if_presented_crashed(
                        &mut host,
                        &mut last_site,
                        &mut presented_url,
                        &frame_tx,
                    );
                    continue;
                }
                maybe = cmd_rx.recv() => match maybe {
                    Some(cmd) => cmd,
                    None => break,
                }
            }
        };
        match cmd {
            HostCommand::Navigate {
                generation,
                url,
                viewport,
                initiator,
            } => {
                let outcome = run_interruptible(
                    drive_navigation(
                        &mut host,
                        &url,
                        viewport,
                        initiator,
                        &mut last_site,
                        &frame_tx,
                        generation,
                        navigation_timeouts,
                    ),
                    &mut cmd_rx,
                    &mut buffered,
                )
                .await;
                match outcome {
                    Interruptible::Done(result) => {
                        let ok = result.is_ok();
                        if let Ok(frame) = &result {
                            presented_url = Some(frame.url.clone());
                        }
                        // A drive that stopped the tab's
                        // renderer (a settle timeout keeping
                        // the presented frame, M3-87 review)
                        // leaves no site attached: the kept
                        // page has no renderer, so neither
                        // record may keep pointing at the
                        // stopped site.
                        if host.site_for_tab(SHELL_TAB_ID).is_none() {
                            last_site = None;
                            presented_url = None;
                        }
                        let failure = result.map_err(|err| frame_failure_from_host(&mut host, err));
                        if !ok {
                            let _ = host.take_dead_renderers();
                        }
                        let _ = frame_tx.send((generation, failure));
                        if ok {
                            notify_if_presented_crashed(
                                &mut host,
                                &mut last_site,
                                &mut presented_url,
                                &frame_tx,
                            );
                        }
                    }
                    Interruptible::Stopped => {
                        let _ = host.stop_tab(SHELL_TAB_ID).await;
                        let _ = host.take_dead_renderers();
                        last_site = None;
                        presented_url = None;
                    }
                    Interruptible::LeftPage => {
                        let _ = host.stop_tab(SHELL_TAB_ID).await;
                        let _ = host.take_dead_renderers();
                        last_site = None;
                        presented_url = None;
                        let _ = frame_tx.send((
                            generation,
                            Err(FrameFailure::Navigation(McpSessionError::NoMatch(
                                "navigation superseded".to_string(),
                            ))),
                        ));
                    }
                    Interruptible::Disconnected => break,
                }
            }
            HostCommand::Scroll {
                scroll_y,
                generation,
            } => {
                let msg = IPCMessage::BrowserToRenderer(BrowserToRenderer::Scroll {
                    tab_id: SHELL_TAB_ID,
                    scroll_y,
                });
                // No renderer attached (`last_site` cleared):
                // either no page was ever presented or the
                // presented frame was kept after its renderer
                // was stopped at a settle timeout (M3-87
                // review). Either way there is nothing to
                // repaint with, and the presented page stays
                // exactly as it is — a benign no-op reply,
                // never a failure page.
                if last_site.is_none() {
                    let _ = frame_tx.send((
                        generation,
                        Err(FrameFailure::Navigation(McpSessionError::NoMatch(
                            "no page to repaint".to_string(),
                        ))),
                    ));
                    continue;
                }
                let result = drive_view_frame(&mut host, &last_site, msg).await;
                let ok = result.is_ok();
                if !ok && host.site_for_tab(SHELL_TAB_ID).is_none() {
                    last_site = None;
                }
                let failure = result.map_err(|err| frame_failure_from_host(&mut host, err));
                if !ok {
                    let _ = host.take_dead_renderers();
                }
                let _ = frame_tx.send((generation, failure));
                if ok {
                    notify_if_presented_crashed(
                        &mut host,
                        &mut last_site,
                        &mut presented_url,
                        &frame_tx,
                    );
                }
            }
            HostCommand::Pump => {
                // One retained-loop step (M3-71): the renderer
                // fires due timers under its deadline and
                // answers with a repainted frame when the page
                // changed, or a bare completion when nothing
                // ran. A bare completion here is "no change",
                // never a navigation failure — it resolves the
                // pump exchange silently.
                let msg = IPCMessage::BrowserToRenderer(BrowserToRenderer::Pump {
                    tab_id: SHELL_TAB_ID,
                });
                match drive_view_frame(&mut host, &last_site, msg).await {
                    Ok(frame) => {
                        let _ = frame_tx.send((PUMP_GENERATION, Ok(frame)));
                        notify_if_presented_crashed(
                            &mut host,
                            &mut last_site,
                            &mut presented_url,
                            &frame_tx,
                        );
                    }
                    Err(_) => {
                        // No change (bare completion), no
                        // retained page, or the renderer is
                        // gone: the pump simply ends — but the
                        // exchange still resolves on the frame
                        // channel so the shell clears its
                        // outstanding flag and can pump again.
                        // A dead presented renderer is reaped
                        // here: `notify_if_presented_crashed`
                        // drains the host's dead-renderer list
                        // and surfaces the crash, and the
                        // periodic prune removes the handle.
                        // Clearing `last_site` afterwards (as
                        // the Scroll/Resize arms do, and only
                        // once that crash check has matched the
                        // dead site if it can) stops a gone
                        // renderer being retried on every pump
                        // until the tick reaps it.
                        let _ = frame_tx.send((
                            PUMP_GENERATION,
                            Err(FrameFailure::Navigation(McpSessionError::NoMatch(
                                "pump: nothing ran".to_string(),
                            ))),
                        ));
                        notify_if_presented_crashed(
                            &mut host,
                            &mut last_site,
                            &mut presented_url,
                            &frame_tx,
                        );
                        if host.site_for_tab(SHELL_TAB_ID).is_none() {
                            last_site = None;
                        }
                    }
                }
            }
            HostCommand::Resize {
                width,
                height,
                scale,
                generation,
            } => {
                let msg = IPCMessage::BrowserToRenderer(BrowserToRenderer::Resize {
                    tab_id: SHELL_TAB_ID,
                    width,
                    height,
                    scale,
                    respond: true,
                });
                // As in the Scroll arm: no renderer attached
                // means a benign no-op, keeping the presented
                // (possibly settle-abandoned) page as it is.
                if last_site.is_none() {
                    let _ = frame_tx.send((
                        generation,
                        Err(FrameFailure::Navigation(McpSessionError::NoMatch(
                            "no page to repaint".to_string(),
                        ))),
                    ));
                    continue;
                }
                let result = drive_view_frame(&mut host, &last_site, msg).await;
                let ok = result.is_ok();
                if !ok && host.site_for_tab(SHELL_TAB_ID).is_none() {
                    last_site = None;
                }
                let failure = result.map_err(|err| frame_failure_from_host(&mut host, err));
                if !ok {
                    let _ = host.take_dead_renderers();
                }
                let _ = frame_tx.send((generation, failure));
                if ok {
                    notify_if_presented_crashed(
                        &mut host,
                        &mut last_site,
                        &mut presented_url,
                        &frame_tx,
                    );
                }
            }
            HostCommand::Click {
                generation,
                x,
                y,
                viewport,
            } => {
                let outcome = run_interruptible(
                    drive_click(
                        &mut host,
                        &mut last_site,
                        presented_url.as_deref(),
                        x,
                        y,
                        viewport,
                        &frame_tx,
                        generation,
                        navigation_timeouts,
                    ),
                    &mut cmd_rx,
                    &mut buffered,
                )
                .await;
                match outcome {
                    Interruptible::Done(result) => {
                        let ok = result.is_ok();
                        if let Ok(frame) = &result {
                            presented_url = Some(frame.url.clone());
                        }
                        // As in the Navigate arm: a stopped
                        // renderer (settle abandonment, or a
                        // click-answer timeout) leaves the
                        // kept page with no site attached.
                        if host.site_for_tab(SHELL_TAB_ID).is_none() {
                            last_site = None;
                            presented_url = None;
                        }
                        if !ok {
                            let _ = host.take_dead_renderers();
                        }
                        let _ = frame_tx.send((generation, result));
                        if ok {
                            notify_if_presented_crashed(
                                &mut host,
                                &mut last_site,
                                &mut presented_url,
                                &frame_tx,
                            );
                        }
                    }
                    Interruptible::Stopped => {
                        let _ = host.stop_tab(SHELL_TAB_ID).await;
                        let _ = host.take_dead_renderers();
                        last_site = None;
                        presented_url = None;
                    }
                    Interruptible::LeftPage => {
                        let _ = host.stop_tab(SHELL_TAB_ID).await;
                        let _ = host.take_dead_renderers();
                        last_site = None;
                        presented_url = None;
                        let _ = frame_tx.send((
                            generation,
                            Err(FrameFailure::Navigation(McpSessionError::NoMatch(
                                "navigation superseded".to_string(),
                            ))),
                        ));
                    }
                    Interruptible::Disconnected => break,
                }
            }
            HostCommand::Hover { x, y } => {
                let url = exchange_hover(&mut host, &last_site, x, y).await;
                notify_if_presented_crashed(
                    &mut host,
                    &mut last_site,
                    &mut presented_url,
                    &frame_tx,
                );
                let _ = hover_tx.send(url);
            }
            HostCommand::LeavePage => {
                presented_url = None;
                host.leave_page(SHELL_TAB_ID);
            }
            HostCommand::Stop => {
                let _ = host.stop_tab(SHELL_TAB_ID).await;
                let _ = host.take_dead_renderers();
                last_site = None;
                presented_url = None;
            }
            HostCommand::Find {
                msg,
                request_id,
                reply,
            } => {
                let result = exchange_find(&mut host, &last_site, msg, request_id, &frame_tx).await;
                notify_if_presented_crashed(
                    &mut host,
                    &mut last_site,
                    &mut presented_url,
                    &frame_tx,
                );
                let _ = reply.send(result);
            }
            HostCommand::FindClear => {
                if let Err(err) = host.queue_message(
                    SHELL_TAB_ID,
                    IPCMessage::BrowserToRenderer(BrowserToRenderer::FindClear {
                        tab_id: SHELL_TAB_ID,
                    }),
                ) {
                    log::error!("remote find clear queue failed: {err}");
                } else if let Err(err) = host.flush(SHELL_TAB_ID).await {
                    log::error!("remote find clear send failed: {err}");
                }
                notify_if_presented_crashed(
                    &mut host,
                    &mut last_site,
                    &mut presented_url,
                    &frame_tx,
                );
            }
            HostCommand::Count { reply } => {
                let _ = host.reap_idle_renderers().await;
                notify_if_presented_crashed(
                    &mut host,
                    &mut last_site,
                    &mut presented_url,
                    &frame_tx,
                );
                let _ = reply.send(host.renderer_count());
            }
            HostCommand::Pids { reply } => {
                let _ = reply.send(host.renderer_pids());
            }
            HostCommand::Field {
                message,
                scroll_y,
                viewport,
                generation,
                reply,
            } => {
                match exchange_field(
                    &mut host,
                    &mut last_site,
                    &mut presented_url,
                    message,
                    scroll_y,
                    viewport,
                )
                .await
                {
                    FieldExchange::Reply(mut field_reply) => {
                        if field_reply.crashed.is_none() {
                            field_reply.crashed =
                                take_presented_crash(&mut host, &mut last_site, &mut presented_url);
                        }
                        let _ = reply.send(field_reply);
                    }
                    FieldExchange::Submit { focused, plan } => {
                        let _ = reply.send(FieldReply {
                            handled: true,
                            focused,
                            frame: None,
                            submitting: true,
                            crashed: None,
                        });
                        let outcome = run_interruptible(
                            drive_form_submit(
                                &mut host,
                                &mut last_site,
                                presented_url.as_deref(),
                                plan,
                                viewport,
                                &frame_tx,
                                generation,
                                navigation_timeouts,
                            ),
                            &mut cmd_rx,
                            &mut buffered,
                        )
                        .await;
                        match outcome {
                            Interruptible::Done(result) => {
                                let ok = result.is_ok();
                                if let Ok(frame) = &result {
                                    presented_url = Some(frame.url.clone());
                                }
                                // As in the Navigate arm: a
                                // stopped renderer leaves the
                                // kept page with no site
                                // attached.
                                if host.site_for_tab(SHELL_TAB_ID).is_none() {
                                    last_site = None;
                                    presented_url = None;
                                }
                                if !ok {
                                    let _ = host.take_dead_renderers();
                                }
                                let _ = frame_tx.send((generation, result));
                                if ok {
                                    notify_if_presented_crashed(
                                        &mut host,
                                        &mut last_site,
                                        &mut presented_url,
                                        &frame_tx,
                                    );
                                }
                            }
                            Interruptible::Stopped => {
                                let _ = host.stop_tab(SHELL_TAB_ID).await;
                                let _ = host.take_dead_renderers();
                                last_site = None;
                                presented_url = None;
                            }
                            Interruptible::LeftPage => {
                                let _ = host.stop_tab(SHELL_TAB_ID).await;
                                let _ = host.take_dead_renderers();
                                last_site = None;
                                presented_url = None;
                                let _ = frame_tx.send((
                                    generation,
                                    Err(FrameFailure::Navigation(McpSessionError::NoMatch(
                                        "navigation superseded".to_string(),
                                    ))),
                                ));
                            }
                            Interruptible::Disconnected => break,
                        }
                    }
                }
            }
        }
    }
    host.persist_storage();
    host.shutdown().await;
}

/// Drive one navigation to its frame: ensure the site's
/// renderer and await its frames (a bare completion before
/// any frame is the renderer's failure answer, so it is
/// asked why). The early first-paint frame is posted to the
/// shell under `EARLY_TAG | generation` as soon as it
/// arrives (M3-87, ADR 0050) so the user sees the page while
/// subresources settle; this drive still returns only at
/// `NavigateComplete`, with the settled frame when one came.
#[allow(clippy::too_many_arguments)]
async fn drive_navigation(
    host: &mut RendererHost,
    url: &str,
    viewport: (f32, f32, f32),
    initiator: Option<String>,
    last_site: &mut Option<String>,
    frame_tx: &std::sync::mpsc::Sender<(u64, FrameResult)>,
    generation: u64,
    navigation_timeouts: NavigationTimeouts,
) -> Result<PresentedFrame, McpSessionError> {
    host.set_viewport_scale(viewport.2);
    let outcome = host
        .ensure_renderer_from(
            SHELL_TAB_ID,
            url,
            (viewport.0, viewport.1),
            initiator.as_deref(),
        )
        .await
        .map_err(|err| worker_error("renderer", &err))?;
    let site = match outcome {
        EnsureOutcome::Spawned { site, .. } | EnsureOutcome::Reused { site, .. } => site,
        EnsureOutcome::SharedTrusted { .. } => {
            return Err(McpSessionError::Network(
                "navigation classified shared-trusted in worker".to_string(),
            ));
        }
    };
    *last_site = Some(site.clone());
    let mut frame = await_navigation_frame(
        host,
        last_site,
        &site,
        url,
        (viewport.0, viewport.1),
        (0, initiator.clone()),
        None,
        frame_tx,
        generation,
        initiator.clone(),
        url.to_string(),
        navigation_timeouts,
    )
    .await?;
    frame.initiator = initiator;
    frame.requested_url = Some(url.to_string());
    Ok(frame)
}

/// Await one navigation's frames from `initial_site`,
/// swapping renderer processes on any `NavigationRedirect`
/// (M3-37) up to the cumulative 5-redirect budget.
///
/// The early first-paint frame is posted to the shell under
/// `EARLY_TAG | generation` and any settled repaint under
/// `SETTLED_TAG | generation` as each arrives (M3-87, ADR
/// 0050); this wait still returns only at that hop's
/// `NavigateComplete`, so a late frame or completion can
/// never be consumed by the next exchange. A bare
/// completion before any frame is the renderer's failure
/// answer, so it is asked why; a completion after a frame
/// is the settle. The first-frame bound covers the wait
/// for the first frame per hop; a separate settle bound
/// covers settling after it, and expiry of either stops
/// the renderer (so no stray message outlives the exchange)
/// and clears `last_site` — after a first frame the
/// already-presented frame is kept, with no renderer left
/// attached to it. Frames posted early or
/// settled carry `frame_initiator`/`frame_requested_url` —
/// the browser-recorded values the caller stamps on the
/// returned frame — because the shell records history from
/// the early adoption (a click's initiator exists only
/// here, never in the shell's pending state).
#[allow(clippy::too_many_arguments)]
async fn await_navigation_frame(
    host: &mut RendererHost,
    last_site: &mut Option<String>,
    initial_site: &str,
    initial_url: &str,
    viewport: (f32, f32),
    initial_chain: (usize, Option<String>),
    form_action: Option<(&[String], &str)>,
    frame_tx: &std::sync::mpsc::Sender<(u64, FrameResult)>,
    generation: u64,
    frame_initiator: Option<String>,
    frame_requested_url: String,
    navigation_timeouts: NavigationTimeouts,
) -> Result<PresentedFrame, McpSessionError> {
    let mut current_site = initial_site.to_string();
    let mut current_url = initial_url.to_string();
    let (mut redirects, mut chain_initiator) = initial_chain;
    loop {
        let site_for_wait = current_site.clone();
        let url_for_wait = current_url.clone();
        enum WaitStep {
            Frame(PresentedFrame),
            Redirect {
                next_url: String,
                redirecting_url: String,
                hops: u8,
            },
        }
        let wait = async {
            let first_deadline = Instant::now() + navigation_timeouts.first_frame;
            let mut settle_deadline: Option<Instant> = None;
            let mut latest: Option<PresentedFrame> = None;
            loop {
                let deadline = settle_deadline.unwrap_or(first_deadline);
                let remaining = deadline.saturating_duration_since(Instant::now());
                let recv = tokio::time::timeout(remaining, host.next_message(&site_for_wait)).await;
                let msg = match recv {
                    Ok(Ok(msg)) => msg,
                    Ok(Err(err)) => return Err(worker_error("renderer", &err)),
                    Err(_) => {
                        if let Some(frame) = latest {
                            log::error!(
                                "renderer navigation for {url_for_wait} did not settle within {:?} of its first frame; stopping its renderer and keeping the presented frame",
                                navigation_timeouts.settle
                            );
                            let _ = host.stop_tab(SHELL_TAB_ID).await;
                            *last_site = None;
                            return Ok(WaitStep::Frame(frame));
                        }
                        // No frame within the bound: stop the
                        // renderer so its late frame/complete
                        // can never be read as the next
                        // exchange's reply.
                        let _ = host.stop_tab(SHELL_TAB_ID).await;
                        *last_site = None;
                        return Err(McpSessionError::Network(
                            "renderer navigation timed out".to_string(),
                        ));
                    }
                };
                match msg {
                    IPCMessage::RendererToBrowser(RendererToBrowser::Frame {
                        tab_id: _,
                        url,
                        title,
                        width,
                        height,
                        rgba,
                        page_height,
                        scroll_y,
                    }) => {
                        let frame = PresentedFrame {
                            url,
                            title,
                            width,
                            height,
                            rgba,
                            page_height,
                            scroll_y,
                            initiator: frame_initiator.clone(),
                            requested_url: Some(frame_requested_url.clone()),
                        };
                        let tag = if settle_deadline.is_none() {
                            EARLY_TAG
                        } else {
                            SETTLED_TAG
                        };
                        let _ = frame_tx.send((tag | generation, Ok(frame.clone())));
                        if settle_deadline.is_none() {
                            settle_deadline = Some(Instant::now() + navigation_timeouts.settle);
                        }
                        latest = Some(frame);
                        continue;
                    }
                    IPCMessage::RendererToBrowser(RendererToBrowser::NavigationRedirect {
                        url: next_url,
                        redirecting_url,
                        hops,
                        ..
                    }) => {
                        if latest.is_none() {
                            return Ok(WaitStep::Redirect {
                                next_url,
                                redirecting_url,
                                hops,
                            });
                        }
                        // A redirect after a frame is outside
                        // the renderer contract (ADR 0050):
                        // keep awaiting the settle, whose
                        // deadline surfaces it instead of
                        // silently swapping pages mid-present.
                        continue;
                    }
                    IPCMessage::RendererToBrowser(RendererToBrowser::NavigateComplete {
                        ..
                    }) => {
                        if let Some(frame) = latest {
                            return Ok(WaitStep::Frame(frame));
                        }
                        return Err(last_navigation_error(
                            host,
                            SHELL_TAB_ID,
                            &site_for_wait,
                            &url_for_wait,
                        )
                        .await);
                    }
                    _ => continue,
                }
            }
        };
        let step = wait.await?;
        match step {
            WaitStep::Frame(frame) => {
                host.note_document(SHELL_TAB_ID, &frame.url);
                return Ok(frame);
            }
            WaitStep::Redirect {
                next_url,
                redirecting_url,
                hops,
            } => {
                redirects += usize::from(hops.max(1));
                if redirects > 5 {
                    return Err(McpSessionError::Network(format!(
                        "too many redirects (max 5) for {next_url}"
                    )));
                }
                if !page_started_url_allowed(&next_url) {
                    return Err(McpSessionError::Network(format!(
                        "refused redirect to {next_url:?}"
                    )));
                }
                if let Some((csp_policies, source_url)) = form_action {
                    if !form_action_allows(csp_policies, source_url, &next_url) {
                        return Err(McpSessionError::Network(format!(
                            "refused form redirect to {next_url:?}"
                        )));
                    }
                }
                let next_initiator = crate::renderer_host::next_chain_initiator(
                    &current_site,
                    &redirecting_url,
                    chain_initiator.as_deref(),
                );
                chain_initiator = Some(next_initiator.clone());
                let remaining_redirects = 5usize.saturating_sub(redirects) as u8;
                let outcome = host
                    .ensure_renderer_with_redirects(
                        SHELL_TAB_ID,
                        &next_url,
                        viewport,
                        Some(next_initiator.as_str()),
                        remaining_redirects,
                    )
                    .await
                    .map_err(|err| worker_error("renderer", &err))?;
                let new_site = match outcome {
                    EnsureOutcome::Spawned { site, .. } | EnsureOutcome::Reused { site, .. } => {
                        site
                    }
                    EnsureOutcome::SharedTrusted { .. } => {
                        return Err(McpSessionError::Network(
                            "redirect classified shared-trusted in worker".to_string(),
                        ));
                    }
                };
                *last_site = Some(new_site.clone());
                current_site = new_site;
                current_url = next_url;
            }
        }
    }
}

/// Whether a page-started navigation may proceed
/// (M3-54 goal 5): http/https only, never a
/// shared-trusted address. `javascript:` links are
/// refused here (the renderer already treats them as
/// no-link); `file:` and friends never reach a renderer.
fn page_started_url_allowed(url: &str) -> bool {
    let Ok(parsed) = spiral_core::Url::parse(url) else {
        return false;
    };
    matches!(parsed.scheme(), "http" | "https")
        && classify_url(url, &crate::renderer_host::shared_trusted_hosts())
            != IsolationClass::SharedTrusted
}

/// The initiator for a click navigation (M3-54 round 3):
/// the browser-recorded navigation target, downgraded
/// to the fail-closed sentinel unless the presented
/// frame's URL is on the same site AND the broker
/// established a document origin without the chain
/// leaving the target site. Dial records alone never
/// widen SameSite.
fn click_initiator(
    target: Option<spiral_core::Url>,
    presented_url: Option<&str>,
    chain_established: bool,
) -> String {
    let Some(target) = target else {
        return CROSS_SITE_INITIATOR.to_string();
    };
    let Some(presented) = presented_url else {
        return CROSS_SITE_INITIATOR.to_string();
    };
    if !chain_established {
        return CROSS_SITE_INITIATOR.to_string();
    }
    let (Some(target_origin), Some(presented_origin)) = (
        spiral_network::Origin::parse(&target.as_str()),
        spiral_network::Origin::parse(presented),
    ) else {
        return CROSS_SITE_INITIATOR.to_string();
    };
    if spiral_network::psl::site_for_origin(&target_origin)
        == spiral_network::psl::site_for_origin(&presented_origin)
    {
        target.as_str()
    } else {
        CROSS_SITE_INITIATOR.to_string()
    }
}

/// Drive one pointer click (M3-54): ask the renderer to
/// hit-test the point; a link answer is checked here and
/// navigated with the presented page recorded as its
/// initiator (the renderer never supplies that), a miss
/// answers `NoMatch` so the shell simply stays put. A
/// click-listener repaint frame (M3-71) arriving ahead of
/// the link answer is forwarded under
/// `CLICK_REPAINT_GENERATION` so the shell adopts it during
/// the click exchange instead of dropping it as stale.
///
/// Two separately bounded phases (M3-87 review): only the
/// wait for the click's answer carries the click-answer
/// bound; once the renderer asks to navigate, the
/// navigation's own first-frame and settle bounds own the
/// rest of the drive. No outer timeout wraps the whole
/// drive, so nothing here can preempt those bounds, drop
/// the navigation wait mid-settle, and leave its renderer
/// sending into the next exchange unread.
#[allow(clippy::too_many_arguments)]
async fn drive_click(
    host: &mut RendererHost,
    last_site: &mut Option<String>,
    presented_url: Option<&str>,
    x: f32,
    y: f32,
    viewport: (f32, f32, f32),
    frame_tx: &std::sync::mpsc::Sender<(u64, FrameResult)>,
    generation: u64,
    navigation_timeouts: NavigationTimeouts,
) -> FrameResult {
    let miss = |error: McpSessionError| FrameFailure::Click {
        error,
        crash: None,
        url: None,
        initiator: None,
    };
    let site = last_site
        .clone()
        .ok_or_else(|| miss(McpSessionError::NoMatch("no page to click".to_string())))?;
    host.set_viewport_scale(viewport.2);
    host.queue_message(
        SHELL_TAB_ID,
        IPCMessage::BrowserToRenderer(BrowserToRenderer::Click {
            tab_id: SHELL_TAB_ID,
            x,
            y,
        }),
    )
    .map_err(|err| miss(worker_error("renderer", &err)))?;
    if let Err(err) = host.flush(SHELL_TAB_ID).await {
        let crash = host.take_last_failure_kind().map(CrashKind::from_host);
        return Err(FrameFailure::Click {
            error: worker_error("renderer", &err),
            crash,
            url: None,
            initiator: None,
        });
    }
    // Phase 1: await the click's answer under its own
    // bound. Click-listener repaints ahead of the answer
    // are forwarded and the wait continues within the same
    // absolute deadline, so repaint traffic cannot extend
    // the phase without limit.
    let answer_deadline = Instant::now() + navigation_timeouts.click_answer;
    let (url, initiator) = loop {
        let remaining = answer_deadline.saturating_duration_since(Instant::now());
        let incoming = match tokio::time::timeout(remaining, host.next_message(&site)).await {
            Ok(Ok(msg)) => msg,
            Ok(Err(err)) => {
                let crash = host.take_last_failure_kind().map(CrashKind::from_host);
                return Err(FrameFailure::Click {
                    error: worker_error("renderer", &err),
                    crash,
                    url: None,
                    initiator: None,
                });
            }
            Err(_) => {
                // The renderer never answered as a click
                // at all: stop it so no late answer can
                // be read as the next exchange's reply,
                // and detach the kept page from its site
                // (the shell keeps the presented pixels;
                // later view requests are benign no-ops).
                log::error!(
                        "click on the presented page was not answered within {:?}; stopping its renderer",
                        navigation_timeouts.click_answer
                    );
                let _ = host.stop_tab(SHELL_TAB_ID).await;
                *last_site = None;
                return Err(miss(McpSessionError::NoMatch(
                    "click timed out".to_string(),
                )));
            }
        };
        match incoming {
            IPCMessage::RendererToBrowser(RendererToBrowser::RequestNavigate { url, .. }) => {
                if !page_started_url_allowed(&url) {
                    return Err(miss(McpSessionError::NoMatch(format!(
                        "refused page-started navigation to {url:?}"
                    ))));
                }
                let initiator = click_initiator(
                    host.navigation_target(SHELL_TAB_ID),
                    presented_url,
                    host.navigation_document(SHELL_TAB_ID).is_some(),
                );
                break (url, initiator);
            }
            // Click-miss acknowledgement, and any other
            // stray traffic: the click simply did nothing.
            IPCMessage::RendererToBrowser(RendererToBrowser::LinkHover { .. })
            | IPCMessage::RendererToBrowser(RendererToBrowser::NavigateComplete { .. }) => {
                return Err(miss(McpSessionError::NoMatch(
                    "no link at click point".to_string(),
                )));
            }
            // Retained-loop click-listener repaint
            // (M3-71): a listener mutated the page ahead
            // of the link answer. Forward it under the
            // click-repaint tag (adopted for the page
            // still presented, even though this click
            // exchange still holds the in-flight flag)
            // and keep awaiting the answer.
            IPCMessage::RendererToBrowser(RendererToBrowser::Frame {
                url,
                title,
                width,
                height,
                rgba,
                page_height,
                scroll_y,
                ..
            }) => {
                let _ = frame_tx.send((
                    CLICK_REPAINT_GENERATION,
                    Ok(PresentedFrame {
                        url,
                        title,
                        width,
                        height,
                        rgba,
                        page_height,
                        scroll_y,
                        initiator: None,
                        requested_url: None,
                    }),
                ));
                continue;
            }
            _ => continue,
        }
    };
    // Phase 2: the click became a navigation. It is owned
    // by `await_navigation_frame`'s first-frame and settle
    // bounds from here, exactly as a typed navigation is;
    // the click-answer bound above never applies again.
    let outcome = host
        .ensure_renderer_from(
            SHELL_TAB_ID,
            &url,
            (viewport.0, viewport.1),
            Some(initiator.as_str()),
        )
        .await
        .map_err(|err| FrameFailure::Click {
            error: worker_error("renderer", &err),
            crash: host.take_last_failure_kind().map(CrashKind::from_host),
            url: Some(url.clone()),
            initiator: Some(initiator.clone()),
        })?;
    let new_site = match outcome {
        EnsureOutcome::Spawned { site, .. } | EnsureOutcome::Reused { site, .. } => site,
        EnsureOutcome::SharedTrusted { .. } => {
            return Err(miss(McpSessionError::NoMatch(
                "page-started navigation classified shared-trusted".to_string(),
            )));
        }
    };
    *last_site = Some(new_site.clone());
    let mut frame = await_navigation_frame(
        host,
        last_site,
        &new_site,
        &url,
        (viewport.0, viewport.1),
        (0, Some(initiator.clone())),
        None,
        frame_tx,
        generation,
        Some(initiator.clone()),
        url.clone(),
        navigation_timeouts,
    )
    .await
    .map_err(|error| FrameFailure::Click {
        error,
        crash: host.take_last_failure_kind().map(CrashKind::from_host),
        url: Some(url.clone()),
        initiator: Some(initiator.clone()),
    })?;
    // Display/find keep the final URL; the
    // browser-validated request is recorded
    // separately for history (round 2).
    frame.requested_url = Some(url.clone());
    frame.initiator = Some(initiator);
    Ok(frame)
}

/// The GET submission URL for a plan (M3-55): the action's
/// existing query is replaced by the encoded fields (the
/// HTML form submission algorithm), fragment dropped. An
/// empty field set navigates to the bare action.
/// Browser-side `form-action` verdict for a redirect hop
/// (M3-55 round 2): every carried source policy must allow
/// `target` from `source`. Unparseable inputs fail closed.
fn form_action_allows(policies: &[String], source: &str, target: &str) -> bool {
    let (Ok(source_url), Ok(target_url)) = (
        spiral_core::Url::parse(source),
        spiral_core::Url::parse(target),
    ) else {
        return false;
    };
    policies.iter().all(|raw| {
        spiral_network::policy::csp_allows_form_action(
            &spiral_network::policy::CspPolicy::parse(raw),
            &source_url,
            &target_url,
        )
    })
}

fn form_get_url(plan: &spiral_core::WindowSubmitPlan) -> String {
    let base = plan.url.split(['?', '#']).next().unwrap_or_default();
    if plan.body.is_empty() {
        base.to_string()
    } else {
        format!("{base}?{}", plan.body)
    }
}

enum FieldExchange {
    Reply(FieldReply),
    Submit {
        focused: bool,
        plan: spiral_core::WindowSubmitPlan,
    },
}

fn unfocused_field_reply(
    host: &mut RendererHost,
    last_site: &mut Option<String>,
    presented_url: &mut Option<String>,
) -> FieldExchange {
    let crashed = take_presented_crash(host, last_site, presented_url);
    FieldExchange::Reply(FieldReply {
        handled: false,
        focused: false,
        frame: None,
        submitting: false,
        crashed,
    })
}

/// One form-field exchange on the worker (M3-55): send the
/// field message, await its `FieldAck`, then either hand back
/// a validated submission plan (driven interruptibly by the
/// worker loop) or repaint the presented page at the current
/// scroll offset.
async fn exchange_field(
    host: &mut RendererHost,
    last_site: &mut Option<String>,
    presented_url: &mut Option<String>,
    message: IPCMessage,
    scroll_y: f32,
    viewport: (f32, f32, f32),
) -> FieldExchange {
    let Some(site) = last_site.clone() else {
        return unfocused_field_reply(host, last_site, presented_url);
    };
    host.set_viewport_scale(viewport.2);
    if host.queue_message(SHELL_TAB_ID, message).is_err() {
        return unfocused_field_reply(host, last_site, presented_url);
    }
    if host.flush(SHELL_TAB_ID).await.is_err() {
        return unfocused_field_reply(host, last_site, presented_url);
    }
    let ack = {
        let wait = async {
            for _ in 0..16 {
                let incoming = host.next_message(&site).await.ok()?;
                if let IPCMessage::RendererToBrowser(RendererToBrowser::FieldAck {
                    handled,
                    focused,
                    submit,
                    ..
                }) = incoming
                {
                    return Some((handled, focused, submit));
                }
            }
            None
        };
        match tokio::time::timeout(Duration::from_secs(30), wait).await {
            Ok(Some(ack)) => ack,
            _ => return unfocused_field_reply(host, last_site, presented_url),
        }
    };
    let (handled, focused, submit) = ack;
    if !handled && submit.is_none() {
        return FieldExchange::Reply(FieldReply {
            handled: false,
            focused,
            frame: None,
            submitting: false,
            crashed: None,
        });
    }
    if let Some(plan) = submit {
        // The browser checks the renderer's plan (M3-55
        // goal 3): page-started rules for both methods,
        // initiator from the presented page record, never
        // from the renderer.
        if !page_started_url_allowed(&plan.url) {
            log::warn!("refusing window form submission to {:?}", plan.url);
            return FieldExchange::Reply(FieldReply {
                handled: true,
                focused,
                frame: None,
                submitting: false,
                crashed: None,
            });
        }
        return FieldExchange::Submit { focused, plan };
    }
    // Plain field interaction: repaint at the current offset.
    let repaint = IPCMessage::BrowserToRenderer(BrowserToRenderer::Scroll {
        tab_id: SHELL_TAB_ID,
        scroll_y,
    });
    match drive_view_frame(host, last_site, repaint).await {
        Ok(frame) => FieldExchange::Reply(FieldReply {
            handled: true,
            focused,
            frame: Some(frame),
            submitting: false,
            crashed: None,
        }),
        Err(err) => {
            log::warn!("window field repaint failed: {err}");
            let crashed = take_presented_crash(host, last_site, presented_url);
            FieldExchange::Reply(FieldReply {
                handled: true,
                focused,
                frame: None,
                submitting: false,
                crashed,
            })
        }
    }
}

/// Drive a validated form submission (GET as a trusted
/// navigation with the presented page as initiator; POST in
/// the destination renderer, adopting its response page).
#[allow(clippy::too_many_arguments)]
async fn drive_form_submit(
    host: &mut RendererHost,
    last_site: &mut Option<String>,
    presented_url: Option<&str>,
    plan: spiral_core::WindowSubmitPlan,
    viewport: (f32, f32, f32),
    frame_tx: &std::sync::mpsc::Sender<(u64, FrameResult)>,
    generation: u64,
    navigation_timeouts: NavigationTimeouts,
) -> FrameResult {
    let fail = |host: &mut RendererHost, error: McpSessionError, url: String, initiator: String| {
        FrameFailure::Click {
            error,
            crash: host.take_last_failure_kind().map(CrashKind::from_host),
            url: Some(url),
            initiator: Some(initiator),
        }
    };
    let mut initiator = click_initiator(
        host.navigation_target(SHELL_TAB_ID),
        presented_url,
        host.navigation_document(SHELL_TAB_ID).is_some(),
    );
    if plan.method == "post" {
        // Destination-renderer routing with manual
        // cross-site redirect hops (round 2): each hop
        // opens grants in the hop target's renderer with
        // the ORIGINAL presented page as initiator, and
        // the browser re-checks page-started rules and
        // form-action (source policies) per hop. The
        // source URL sent onward is the browser's own
        // presented record, never the renderer's claim.
        let source_url = presented_url
            .map(str::to_string)
            .unwrap_or_else(|| plan.source_url.clone());
        let mut current_url = plan.url.clone();
        let current_body = plan.body.clone();
        let mut redirects = 0usize;
        loop {
            let dest = match host
                .ensure_renderer_for_submit(
                    SHELL_TAB_ID,
                    &current_url,
                    (viewport.0, viewport.1),
                    Some(initiator.as_str()),
                )
                .await
            {
                Ok(EnsureOutcome::Spawned { site, .. })
                | Ok(EnsureOutcome::Reused { site, .. }) => site,
                Ok(EnsureOutcome::SharedTrusted { .. }) => {
                    return Err(fail(
                        host,
                        McpSessionError::Network(format!(
                            "refusing shared-trusted form target {current_url:?}"
                        )),
                        current_url,
                        initiator,
                    ));
                }
                Err(err) => {
                    let error = worker_error("renderer", &err);
                    return Err(fail(host, error, current_url, initiator));
                }
            };
            *last_site = Some(dest.clone());
            let queued = host.queue_message(
                SHELL_TAB_ID,
                IPCMessage::BrowserToRenderer(BrowserToRenderer::WindowSubmitPost {
                    tab_id: SHELL_TAB_ID,
                    url: current_url.clone(),
                    body: current_body.clone(),
                    source_url: source_url.clone(),
                    csp_policies: plan.csp_policies.clone(),
                    referrer_policy: plan.referrer_policy.clone(),
                }),
            );
            if queued.is_err() || host.flush(SHELL_TAB_ID).await.is_err() {
                return Err(fail(
                    host,
                    McpSessionError::Network("renderer queue failed".to_string()),
                    current_url,
                    initiator,
                ));
            }
            enum PostWait {
                Frame(PresentedFrame),
                Redirect { url: String, post_replay: bool },
            }
            let wait = async {
                // First-paint/settle phases as in
                // `await_navigation_frame` (M3-87, ADR 0050):
                // the early frame presents immediately, this
                // wait still ends only at `NavigateComplete`.
                let first_deadline = Instant::now() + navigation_timeouts.first_frame;
                let mut settle_deadline: Option<Instant> = None;
                let mut latest: Option<PresentedFrame> = None;
                loop {
                    let deadline = settle_deadline.unwrap_or(first_deadline);
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    let incoming = match tokio::time::timeout(remaining, host.next_message(&dest))
                        .await
                    {
                        Ok(Ok(msg)) => msg,
                        Ok(Err(_)) => return None,
                        Err(_) => {
                            if let Some(frame) = latest {
                                log::error!(
                                        "form POST for {current_url} did not settle within {:?} of its first frame; stopping its renderer and keeping the presented frame",
                                        navigation_timeouts.settle
                                    );
                                let _ = host.stop_tab(SHELL_TAB_ID).await;
                                *last_site = None;
                                return Some(Ok(PostWait::Frame(frame)));
                            }
                            // As in `await_navigation_frame`:
                            // stop the renderer so no late
                            // message outlives this exchange.
                            let _ = host.stop_tab(SHELL_TAB_ID).await;
                            *last_site = None;
                            return None;
                        }
                    };
                    match incoming {
                        IPCMessage::RendererToBrowser(RendererToBrowser::Frame {
                            url,
                            title,
                            width,
                            height,
                            rgba,
                            page_height,
                            scroll_y,
                            ..
                        }) => {
                            let frame = PresentedFrame {
                                url,
                                title,
                                width,
                                height,
                                rgba,
                                page_height,
                                scroll_y,
                                // Browser-recorded values the
                                // caller stamps on the returned
                                // frame, carried here too: the
                                // shell records history from the
                                // early adoption (see
                                // `await_navigation_frame`).
                                initiator: Some(initiator.clone()),
                                requested_url: Some(current_url.clone()),
                            };
                            let tag = if settle_deadline.is_none() {
                                EARLY_TAG
                            } else {
                                SETTLED_TAG
                            };
                            let _ = frame_tx.send((tag | generation, Ok(frame.clone())));
                            if settle_deadline.is_none() {
                                settle_deadline = Some(Instant::now() + navigation_timeouts.settle);
                            }
                            latest = Some(frame);
                            continue;
                        }
                        IPCMessage::RendererToBrowser(RendererToBrowser::FormRedirect {
                            url,
                            post_replay,
                            ..
                        }) => {
                            if latest.is_some() {
                                // Outside the renderer contract
                                // after a frame (ADR 0050): the
                                // settle deadline surfaces it.
                                continue;
                            }
                            // The replayed body is the
                            // browser's own (round 3): the
                            // redirecting renderer's copy
                            // is deliberately not read.
                            return Some(Ok(PostWait::Redirect { url, post_replay }));
                        }
                        IPCMessage::RendererToBrowser(RendererToBrowser::NavigateComplete {
                            ..
                        }) => {
                            if let Some(frame) = latest {
                                return Some(Ok(PostWait::Frame(frame)));
                            }
                            return Some(Err(last_navigation_error(
                                host,
                                SHELL_TAB_ID,
                                &dest,
                                &current_url,
                            )
                            .await));
                        }
                        _ => continue,
                    }
                }
            };
            let waited = match wait.await {
                Some(Ok(outcome)) => outcome,
                Some(Err(err)) => {
                    return Err(fail(host, err, current_url, initiator));
                }
                None => {
                    return Err(fail(
                        host,
                        McpSessionError::Network("form submission timed out".to_string()),
                        current_url,
                        initiator,
                    ));
                }
            };
            match waited {
                PostWait::Frame(mut frame) => {
                    host.note_document(SHELL_TAB_ID, &frame.url);
                    frame.requested_url = Some(current_url);
                    frame.initiator = Some(initiator);
                    return Ok(frame);
                }
                PostWait::Redirect {
                    url: next_url,
                    post_replay,
                } => {
                    // Every FormRedirect is a cross-site
                    // hop (round 3): the chain's initiator
                    // becomes the fail-closed sentinel for
                    // the rest of the chain, so a bounce
                    // back to the submitting site (A->B->A)
                    // cannot re-samesite its Strict cookies
                    // on a URL the redirector chose. POST
                    // replays keep the browser's own body,
                    // never the redirecting renderer's.
                    initiator = CROSS_SITE_INITIATOR.to_string();
                    redirects += 1;
                    if redirects > 5
                        || !page_started_url_allowed(&next_url)
                        || !form_action_allows(&plan.csp_policies, &source_url, &next_url)
                    {
                        return Err(fail(
                            host,
                            McpSessionError::Network(format!(
                                "refusing form redirect to {next_url:?}"
                            )),
                            next_url,
                            initiator,
                        ));
                    }
                    if post_replay {
                        current_url = next_url;
                        continue;
                    }
                    let url = next_url;
                    let outcome = host
                        .ensure_renderer_with_redirects(
                            SHELL_TAB_ID,
                            &url,
                            (viewport.0, viewport.1),
                            Some(initiator.as_str()),
                            5usize.saturating_sub(redirects) as u8,
                        )
                        .await;
                    let new_site = match outcome {
                        Ok(EnsureOutcome::Spawned { site, .. })
                        | Ok(EnsureOutcome::Reused { site, .. }) => site,
                        _ => {
                            return Err(fail(
                                host,
                                McpSessionError::Network(format!(
                                    "form navigation to {url:?} could not start"
                                )),
                                url,
                                initiator,
                            ));
                        }
                    };
                    *last_site = Some(new_site.clone());
                    return match await_navigation_frame(
                        host,
                        last_site,
                        &new_site,
                        &url,
                        (viewport.0, viewport.1),
                        (redirects, Some(initiator.clone())),
                        Some((&plan.csp_policies, &source_url)),
                        frame_tx,
                        generation,
                        Some(initiator.clone()),
                        url.clone(),
                        navigation_timeouts,
                    )
                    .await
                    {
                        Ok(mut frame) => {
                            frame.requested_url = Some(url);
                            frame.initiator = Some(initiator);
                            Ok(frame)
                        }
                        Err(err) => Err(fail(host, err, url, initiator)),
                    };
                }
            }
        }
    }
    let url = form_get_url(&plan);
    let outcome = host
        .ensure_renderer_from(
            SHELL_TAB_ID,
            &url,
            (viewport.0, viewport.1),
            Some(initiator.as_str()),
        )
        .await;
    let new_site = match outcome {
        Ok(EnsureOutcome::Spawned { site, .. }) | Ok(EnsureOutcome::Reused { site, .. }) => site,
        _ => {
            return Err(fail(
                host,
                McpSessionError::Network(format!("form navigation to {url:?} could not start")),
                url,
                initiator,
            ));
        }
    };
    *last_site = Some(new_site.clone());
    let get_source_url = presented_url.unwrap_or(&plan.source_url);
    match await_navigation_frame(
        host,
        last_site,
        &new_site,
        &url,
        (viewport.0, viewport.1),
        (0, Some(initiator.clone())),
        Some((&plan.csp_policies, get_source_url)),
        frame_tx,
        generation,
        Some(initiator.clone()),
        url.clone(),
        navigation_timeouts,
    )
    .await
    {
        Ok(mut frame) => {
            frame.requested_url = Some(url);
            frame.initiator = Some(initiator);
            Ok(frame)
        }
        Err(err) => Err(fail(host, err, url, initiator)),
    }
}

/// One hover exchange on the worker (M3-54): queue+flush
/// the hover point, then await its `LinkHover` answer.
async fn exchange_hover(
    host: &mut RendererHost,
    last_site: &Option<String>,
    x: f32,
    y: f32,
) -> Option<String> {
    let site = last_site.as_deref()?;
    host.queue_message(
        SHELL_TAB_ID,
        IPCMessage::BrowserToRenderer(BrowserToRenderer::Hover {
            tab_id: SHELL_TAB_ID,
            x,
            y,
        }),
    )
    .ok()?;
    host.flush(SHELL_TAB_ID).await.ok()?;
    for _ in 0..16 {
        let incoming = tokio::time::timeout(Duration::from_secs(5), host.next_message(site))
            .await
            .ok()?
            .ok()?;
        match incoming {
            IPCMessage::RendererToBrowser(RendererToBrowser::LinkHover { url, .. }) => {
                return url;
            }
            IPCMessage::RendererToBrowser(RendererToBrowser::NavigateComplete { .. }) => {
                return None;
            }
            _ => continue,
        }
    }
    None
}

/// One scroll/resize view exchange on the worker
/// (M3-53): queue+flush the message, then await the
/// repainted `Frame` it answers with.
async fn drive_view_frame(
    host: &mut RendererHost,
    last_site: &Option<String>,
    msg: IPCMessage,
) -> Result<PresentedFrame, McpSessionError> {
    let site = last_site
        .as_deref()
        .ok_or_else(|| McpSessionError::Network("no page to repaint".to_string()))?;
    host.queue_message(SHELL_TAB_ID, msg)
        .map_err(|err| worker_error("renderer", &err))?;
    host.flush(SHELL_TAB_ID)
        .await
        .map_err(|err| worker_error("renderer", &err))?;
    let wait = async {
        loop {
            let incoming = host
                .next_message(site)
                .await
                .map_err(|err| worker_error("renderer", &err))?;
            match incoming {
                IPCMessage::RendererToBrowser(RendererToBrowser::Frame {
                    url,
                    title,
                    width,
                    height,
                    rgba,
                    page_height,
                    scroll_y,
                    ..
                }) => {
                    return Ok(PresentedFrame {
                        url,
                        title,
                        width,
                        height,
                        rgba,
                        page_height,
                        scroll_y,
                        initiator: None,
                        requested_url: None,
                    });
                }
                // The renderer's explicit no-frame reply
                // (nothing retained to repaint): fail the
                // view request now instead of timing out.
                IPCMessage::RendererToBrowser(RendererToBrowser::NavigateComplete { .. }) => {
                    return Err(McpSessionError::Network(
                        "renderer produced no repainted frame".to_string(),
                    ));
                }
                _ => {}
            }
        }
    };
    match tokio::time::timeout(Duration::from_secs(30), wait).await {
        Ok(result) => result,
        Err(_) => Err(McpSessionError::Network(
            "renderer view repaint timed out".to_string(),
        )),
    }
}

/// One find exchange on the worker: queue+flush the request,
/// then await the matching `FindResult`. A repainted frame
/// arriving first (find scrolling its match into view,
/// M3-53) is forwarded to the shell as a view frame.
async fn exchange_find(
    host: &mut RendererHost,
    last_site: &Option<String>,
    msg: IPCMessage,
    request_id: u64,
    frame_tx: &std::sync::mpsc::Sender<(u64, FrameResult)>,
) -> Option<(usize, usize)> {
    let site = last_site.as_deref()?;
    host.queue_message(SHELL_TAB_ID, msg).ok()?;
    host.flush(SHELL_TAB_ID).await.ok()?;
    for _ in 0..16 {
        let incoming = tokio::time::timeout(Duration::from_secs(5), host.next_message(site))
            .await
            .ok()?
            .ok()?;
        match incoming {
            IPCMessage::RendererToBrowser(RendererToBrowser::FindResult {
                request_id: got,
                current,
                total,
                ..
            }) if got == request_id => {
                return Some((current, total));
            }
            IPCMessage::RendererToBrowser(RendererToBrowser::Frame {
                url,
                title,
                width,
                height,
                rgba,
                page_height,
                scroll_y,
                ..
            }) => {
                let _ = frame_tx.send((
                    FIND_GENERATION,
                    Ok(PresentedFrame {
                        url,
                        title,
                        width,
                        height,
                        rgba,
                        page_height,
                        scroll_y,
                        initiator: None,
                        requested_url: None,
                    }),
                ));
            }
            _ => {}
        }
    }
    None
}

/// One validated download request ready for the worker.
struct PreparedDownload {
    url: String,
    dest: PathBuf,
    page_url: String,
    offer: Option<DownloadOffer>,
    filename: String,
}

/// Text the status strip shows for a finished download.
fn download_notice_text(notice: &DownloadNotice) -> String {
    match &notice.state {
        DownloadState::Complete => {
            format!("Saved {} ({} bytes)", notice.filename, notice.bytes)
        }
        DownloadState::Cancelled => format!("Download cancelled: {}", notice.filename),
        DownloadState::Failed(reason) => {
            format!("Download failed: {}: {reason}", notice.filename)
        }
    }
}

/// A download the worker is transferring (M3-63).
struct ActiveDownload {
    id: u64,
    url: String,
    filename: String,
    offer: Option<DownloadOffer>,
    progress: DownloadProgress,
    cancel: DownloadCancel,
}

/// Snapshot of the transfer in flight, for tests and chrome.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DownloadActivity {
    /// Source URL.
    pub url: String,
    /// File name shown to the user.
    pub filename: String,
    /// Bytes written so far and the declared total, if any.
    pub progress: DownloadProgress,
}

/// The outcome of the most recent download, shown in the chrome
/// until the next navigation or download (M3-63).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DownloadNotice {
    /// Source URL.
    pub url: String,
    /// File name shown to the user.
    pub filename: String,
    /// Path actually written, when the file landed.
    pub dest: Option<PathBuf>,
    /// Bytes written (`0` unless complete).
    pub bytes: u64,
    /// Final outcome.
    pub state: DownloadState,
}

/// One request to the download worker thread.
struct DownloadCommand {
    id: u64,
    url: String,
    dest: PathBuf,
    page_url: String,
    cancel: DownloadCancel,
}

/// Updates posted by the download worker thread.
enum DownloadEvent {
    Progress {
        id: u64,
        progress: DownloadProgress,
    },
    Finished {
        id: u64,
        result: DownloadResult<DownloadRecord>,
    },
}

/// Download worker thread body: owns the `DownloadManager` and a
/// current-thread runtime, serving one transfer at a time off the
/// window's thread and posting progress and outcomes back (M3-63).
fn download_worker(
    mut manager: DownloadManager,
    runtime: tokio::runtime::Runtime,
    cmd_rx: std::sync::mpsc::Receiver<DownloadCommand>,
    events: std::sync::mpsc::Sender<DownloadEvent>,
) {
    while let Ok(command) = cmd_rx.recv() {
        let progress_events = events.clone();
        let id = command.id;
        let result = runtime.block_on(manager.download_with_progress(
            &command.url,
            &command.dest,
            Some(&command.page_url),
            &command.cancel,
            |progress| {
                let _ = progress_events.send(DownloadEvent::Progress { id, progress });
            },
        ));
        let _ = events.send(DownloadEvent::Finished { id, result });
    }
}

pub struct ShellApp {
    config: WindowConfig,
    fixture: &'static FixturePage,
    frame: SoftwareRenderer,
    background: u32,
    ui: BrowserUi,
    surface_state: Option<WindowSurface>,
    /// Stored-DOM page session for trusted in-process surfaces
    /// (fixtures, `about:`) only. Network pages never enter it
    /// (M3-19 slice 3 removes its client from this module).
    session: PageSession,
    /// Trusted-surface subresource client and runtime (M3-64):
    /// trusted in-process pages collect page styles and load
    /// page images through the same shared helpers as the
    /// renderer and PNG slice. Trusted surfaces have no document
    /// CSP context, so their styles and attributes apply
    /// unfiltered.
    trusted_client: spiral_network::Client<spiral_net::DnsResolver>,
    trusted_runtime: tokio::runtime::Runtime,
    /// Command channel to the renderer-host worker thread,
    /// which owns the `RendererHost` and its tokio runtime for
    /// this shell's whole life (transports are runtime-bound:
    /// a per-navigation runtime would invalidate them on
    /// reuse). Dropped with the shell to end the worker.
    host_cmd: Option<tokio::sync::mpsc::UnboundedSender<HostCommand>>,
    /// Handle to the renderer-host worker thread. Joined on drop
    /// after `host_cmd` closes, so shutdown work such as storage
    /// snapshot persistence completes before the shell returns.
    host_worker: Option<std::thread::JoinHandle<()>>,
    /// Navigation results posted by the host worker, tagged
    /// with the generation that requested them.
    frame_rx: std::sync::mpsc::Receiver<(u64, FrameResult)>,
    /// Hover answers (link URL under the pointer) from
    /// the host worker (M3-54).
    hover_rx: std::sync::mpsc::Receiver<Option<String>>,
    /// Whether a remote navigation is awaiting its frame.
    navigation_in_flight: bool,
    /// Monotonic navigation counter; every new navigation
    /// (any kind) invalidates the previous generation's
    /// in-flight result.
    nav_generation: u64,
    /// Generation of the pending remote navigation, if any.
    pending_generation: Option<u64>,
    /// Generation whose early first-paint frame has already
    /// been adopted as the presented page (M3-87, ADR 0050),
    /// while its navigation is still marked in flight until
    /// settle. The navigation's own result then repaints
    /// without recording a second history entry, and a
    /// settle error does not replace the presented page.
    early_presented_generation: Option<u64>,
    /// Scroll/resize view requests currently outstanding
    /// with the host worker (M3-53 round 1: at most one;
    /// later targets wait in the pending slots below so a
    /// burst of wheel events costs one repaint). Keeps
    /// the event loop polling while idle.
    view_outstanding: usize,
    /// Latest scroll target waiting for the outstanding
    /// view request to land.
    pending_scroll: Option<f32>,
    /// Latest resize waiting likewise (sent before any
    /// pending scroll, which then applies to the new size).
    pending_resize: Option<(f32, f32, f32)>,
    /// A failure page is currently presented (M3-53
    /// round 2): late view replies must not paint over it.
    failure_shown: bool,
    /// Whether the failure/stop page represents a failed in-flight
    /// navigation (so reload retries `pending_initiator` and pushes a
    /// new history entry) rather than a crashed already-presented page
    /// (so reload behaves as a history reload).
    retry_failed_load: bool,
    /// Back/forward stack and current position (M3-54).
    history_stack: Vec<HistoryEntry>,
    history_index: Option<usize>,
    /// The in-flight load is a history traversal/reload:
    /// adoption updates the current entry instead of
    /// pushing a new one.
    loading_history: bool,
    /// Initiator recorded for the in-flight navigation.
    pending_initiator: Option<String>,
    /// Scroll offset to restore after a history load.
    pending_history_scroll: Option<f32>,
    /// History index a history load will commit on
    /// adoption (round 2: transactional — the live index
    /// only moves when the load lands).
    pending_history_index: Option<usize>,
    /// Browser-recorded URL of the in-flight typed/link
    /// navigation, for its history entry (round 2).
    pending_entry_url: Option<String>,
    /// Link URL shown in the status strip, if hovering one.
    status_line: String,
    /// A hover exchange is outstanding with the worker.
    hover_outstanding: bool,
    /// A retained-loop pump exchange is outstanding with the
    /// worker (M3-71): at most one at a time, like view
    /// requests, so the frame loop never queues pumps.
    pump_outstanding: bool,
    /// Page form field holds focus in the renderer
    /// (M3-55): text keys route there instead of the
    /// chrome editors while set.
    field_focused: bool,
    /// Latest hover point waiting for the outstanding reply.
    pending_hover: Option<(f32, f32)>,
    /// Point the outstanding hover exchange was sent for:
    /// replies only apply while the pointer is still there.
    hover_reply_point: Option<(f32, f32)>,
    /// Last pointer position (viewport-logical pixels).
    cursor_pos: (f32, f32),
    /// Cached status-strip frame keyed by its inputs.
    status_cache: Option<(StatusCacheKey, SoftwareRenderer)>,
    /// Logical viewport size `(width, height)` in pixels.
    viewport: (f32, f32),
    /// Display scale factor (device px per logical px).
    scale_factor: f32,
    /// Current vertical scroll offset, logical pixels.
    scroll_y: f32,
    /// Last renderer-reported page height, logical pixels
    /// (0 until a remote frame lands).
    page_height: f32,
    /// Which pipeline produced the presented page.
    kind: PageKind,
    /// Renderer-reported final URL/title of the presented page.
    remote_url: Option<String>,
    remote_title: Option<String>,
    /// URL of the in-flight remote navigation, if any.
    pending_url: Option<String>,
    /// Failure of the most recent remote navigation, if any.
    navigation_error: Option<String>,
    /// The file the page on screen offers to save (M3-59).
    download_offer: Option<DownloadOffer>,
    /// Last find status reported for a remote page.
    remote_find_status: (usize, usize),
    /// Shell-side mirror of the active find query (the remote
    /// page's DOM lives in the renderer).
    remote_find_query: String,
    /// Monotonic find request correlation counter.
    find_request_seq: u64,
    /// Trusted-surface page loads through the shell's own
    /// session (counting seam for the isolation proof: a
    /// remote navigation must never increase this, because
    /// network bytes never enter the shell session).
    session_page_loads: usize,
    /// Profile-partitioned history (M3-02).
    history: HistoryStore,
    /// Durable history snapshot path, when configured.
    history_path: Option<PathBuf>,
    /// Download manager worker (M3-02; user/agent clients split
    /// in M3-21; runs off the window thread from M3-63): command
    /// sent to the worker, events it posts back, and its join
    /// handle.
    download_cmd: Option<std::sync::mpsc::Sender<DownloadCommand>>,
    download_worker: Option<std::thread::JoinHandle<()>>,
    download_rx: std::sync::mpsc::Receiver<DownloadEvent>,
    /// Monotonic download id counter.
    download_seq: u64,
    /// The download transfer currently in flight, if any.
    active_download: Option<ActiveDownload>,
    /// Outcome of the most recent download, shown until the next
    /// navigation or download.
    last_download: Option<DownloadNotice>,
    /// Text the status strip shows for the download in flight or
    /// its result; takes precedence over hover/URL text.
    download_status: Option<String>,
    /// The last finished result, for synchronous callers.
    finished_download: Option<(u64, DownloadResult<DownloadRecord>)>,
    downloads_dir: Option<PathBuf>,
    mode: ChromeMode,
    /// Local Network Access permissions, shared with every
    /// renderer's broker.
    permissions: LocalNetworkAccess,
    /// The permission prompt on screen, if any.
    shown_prompt: Option<ShownPrompt>,
    /// The saved-permissions view on screen, if any (M3-36).
    shown_permissions: Option<ShownPermissions>,
    /// The agent approval prompt on screen, if any (M3-61).
    shown_approval: Option<ShownApproval>,
    /// The browser-owned MCP server, while running (M3-61).
    mcp_server: Option<RunningMcpServer>,
    /// Text being edited in UrlBar/Find mode.
    chrome_text: String,
    modifiers: ModifiersState,
}

impl Drop for ShellApp {
    fn drop(&mut self) {
        // Closing the window during a download cancels it and waits
        // for the worker to remove its `.part` file (M3-63).
        if let Some(active) = self.active_download.take() {
            active.cancel.cancel();
        }
        drop(self.download_cmd.take());
        if let Some(worker) = self.download_worker.take() {
            if worker.join().is_err() {
                log::error!("download worker panicked");
            }
        }
        // Closing the channel ends the host worker loop; waiting
        // for the thread keeps its shutdown persistence from
        // racing whatever the caller does with the profile next.
        drop(self.host_cmd.take());
        if let Some(worker) = self.host_worker.take() {
            let _ = worker.join();
        }
    }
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
    /// Build the shell around `fixture` (headless-safe: the
    /// window surface is only created in `resumed`).
    pub fn new(config: WindowConfig, fixture: &'static FixturePage) -> WindowResult<Self> {
        // Trusted-surface session only (fixtures, `about:`):
        // network pages are fetched and parsed by renderer
        // processes (M3-19), never by this process.
        let session = PageSession::new().map_err(|err| WindowError::Session(err.to_string()))?;
        let trusted_runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|err| WindowError::Session(err.to_string()))?;
        let mut trusted_resolver = spiral_net::DnsResolver::new();
        trusted_resolver
            .init()
            .map_err(|err| WindowError::Session(err.to_string()))?;
        let mut trusted_client = spiral_network::Client::new(trusted_resolver);
        trusted_client.set_filter(Some(Box::new(spiral_filter::Filter::with_default_policy())));
        // The renderer host lives on its own worker thread
        // with its own runtime (transports are runtime-bound);
        // the shell talks to it over channels only.
        let (host_cmd, host_cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let (frame_tx, frame_rx) = std::sync::mpsc::channel();
        let (hover_tx, hover_rx) = std::sync::mpsc::channel();
        // M3-22: spawned renderers get a directory inside the
        // persistent profile so their HSTS store survives restarts. Ephemeral profiles get
        // no directory: renderer security state stays in memory.
        let profile_dir = if config.ephemeral {
            None
        } else {
            config.history_dir.clone()
        };
        let permissions = LocalNetworkAccess::interactive(
            profile_dir
                .as_ref()
                .map(|dir| dir.join("local-network.txt")),
        );
        let renderer_dir = profile_dir.as_deref().map(renderer_profile_dir);
        let host_permissions = permissions.clone();
        // One browser-owned cookie store per profile
        // (M3-56, ADR 0046), created here in the browser
        // process and shared by the renderer host worker
        // (via the broker) and downloads. Agent sessions
        // and agent downloads get a separate memory-only
        // store, never the user's.
        let user_cookies: std::sync::Arc<dyn spiral_network::CookieStore> =
            std::sync::Arc::new(crate::cookies::PersistentCookieStore::open(
                profile_dir.as_ref().map(|dir| dir.join("cookies.bin")),
            ));
        let agent_cookies: std::sync::Arc<dyn spiral_network::CookieStore> =
            std::sync::Arc::new(crate::cookies::PersistentCookieStore::open(None));
        let host_cookies = std::sync::Arc::clone(&user_cookies);
        let navigation_timeouts = config.navigation_timeouts;
        let profile = if config.ephemeral {
            ProfileMode::Ephemeral
        } else {
            ProfileMode::Persistent
        };
        let host_worker = std::thread::spawn(move || {
            host_worker(
                host_cmd_rx,
                frame_tx,
                hover_tx,
                renderer_dir,
                profile_dir,
                host_permissions,
                host_cookies,
                navigation_timeouts,
                profile,
            );
        });
        let downloads = DownloadManager::new(user_cookies, agent_cookies)
            .map_err(|err| WindowError::Session(err.to_string()))?;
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
        let download_runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|err| WindowError::Session(err.to_string()))?;
        let (download_cmd_tx, download_cmd_rx) = std::sync::mpsc::channel();
        let (download_event_tx, download_event_rx) = std::sync::mpsc::channel();
        let download_thread = std::thread::spawn(move || {
            download_worker(
                downloads,
                download_runtime,
                download_cmd_rx,
                download_event_tx,
            );
        });
        // Never the working directory (M3-21): no configured or
        // home Downloads directory means downloads are refused.
        let downloads_dir = config.downloads_dir.clone().or_else(default_downloads_dir);
        let mut ui = BrowserUi::new();
        ui.add_tab(fixture.url);
        ui.set_url_bar(fixture.url);
        let viewport = (config.width as f32, config.height as f32);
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
            trusted_client,
            trusted_runtime,
            host_cmd: Some(host_cmd),
            host_worker: Some(host_worker),
            frame_rx,
            hover_rx,
            navigation_in_flight: false,
            kind: PageKind::Fixture,
            remote_url: None,
            remote_title: None,
            pending_url: None,
            navigation_error: None,
            download_offer: None,
            remote_find_status: (0, 0),
            remote_find_query: String::new(),
            find_request_seq: 0,
            session_page_loads: 0,
            nav_generation: 0,
            pending_generation: None,
            early_presented_generation: None,
            view_outstanding: 0,
            pending_scroll: None,
            pending_resize: None,
            failure_shown: false,
            retry_failed_load: false,
            history_stack: Vec::new(),
            history_index: None,
            loading_history: false,
            pending_initiator: None,
            pending_history_scroll: None,
            pending_history_index: None,
            pending_entry_url: None,
            status_line: String::new(),
            hover_outstanding: false,
            pump_outstanding: false,
            field_focused: false,
            pending_hover: None,
            hover_reply_point: None,
            cursor_pos: (0.0, 0.0),
            status_cache: None,
            viewport,
            scale_factor: 1.0,
            scroll_y: 0.0,
            page_height: 0.0,
            history,
            history_path,
            download_cmd: Some(download_cmd_tx),
            download_worker: Some(download_thread),
            download_rx: download_event_rx,
            download_seq: 0,
            active_download: None,
            last_download: None,
            download_status: None,
            finished_download: None,
            downloads_dir,
            mode: ChromeMode::Normal,
            permissions,
            shown_prompt: None,
            shown_permissions: None,
            shown_approval: None,
            mcp_server: None,
            chrome_text: String::new(),
            modifiers: ModifiersState::empty(),
        };
        app.open_fixture(fixture)?;
        if let Some(mcp) = app.config.mcp.clone() {
            if let Err(err) = app.start_mcp_server(mcp) {
                return Err(WindowError::Mcp(err));
            }
        }
        Ok(app)
    }

    /// The URL the chrome considers current (loaded page, or
    /// the opening fixture before any navigation).
    pub fn current_url(&self) -> &str {
        match self.kind {
            PageKind::Remote => self
                .remote_url
                .as_deref()
                .or(self.pending_url.as_deref())
                .unwrap_or(self.fixture.url),
            PageKind::Fixture => self.session.current_url().unwrap_or(self.fixture.url),
        }
    }

    /// Title of the presented page, as reported by whichever
    /// pipeline produced it.
    pub fn document_title(&self) -> Option<String> {
        match self.kind {
            PageKind::Fixture => self.session.document_title(),
            PageKind::Remote => self.remote_title.clone(),
        }
    }

    /// The frame the window would present right now.
    pub fn frame(&self) -> &SoftwareRenderer {
        &self.frame
    }

    /// Durable history store behind the chrome.
    pub fn history(&self) -> &HistoryStore {
        &self.history
    }

    /// Live per-site renderer processes, asked of the host
    /// worker (which owns the host).
    pub fn renderer_count(&mut self) -> usize {
        let (reply_tx, reply_rx) = std::sync::mpsc::channel();
        let Some(cmd) = &self.host_cmd else {
            return 0;
        };
        if cmd.send(HostCommand::Count { reply: reply_tx }).is_err() {
            return 0;
        }
        reply_rx.recv_timeout(Duration::from_secs(5)).unwrap_or(0)
    }

    /// OS process IDs of live per-site renderer processes (M3-60).
    pub fn renderer_pids(&mut self) -> Vec<u32> {
        let (reply_tx, reply_rx) = std::sync::mpsc::channel();
        let Some(cmd) = &self.host_cmd else {
            return Vec::new();
        };
        if cmd.send(HostCommand::Pids { reply: reply_tx }).is_err() {
            return Vec::new();
        }
        reply_rx
            .recv_timeout(Duration::from_secs(5))
            .unwrap_or_default()
    }

    /// The bridge of the running MCP server, if any (M3-61).
    #[must_use]
    pub fn mcp_bridge(&self) -> Option<Arc<McpBridge>> {
        self.mcp_server.as_ref().and_then(RunningMcpServer::bridge)
    }

    /// Whether the browser-owned MCP server is running.
    #[must_use]
    pub fn mcp_server_running(&self) -> bool {
        self.mcp_server
            .as_ref()
            .is_some_and(RunningMcpServer::is_running)
    }

    /// What the window status strip says while the MCP server
    /// runs (M3-61): transport and, for HTTP, the bound address.
    #[must_use]
    pub fn mcp_server_status(&self) -> Option<String> {
        let server = self.mcp_server.as_ref()?;
        if !server.is_running() {
            return None;
        }
        let detail = match server.transport() {
            McpTransport::Stdio => "stdio".to_string(),
            McpTransport::LoopbackHttp { .. } => server.bound_addr().map_or_else(
                || "loopback HTTP".to_string(),
                |addr| format!("http://{addr}"),
            ),
        };
        Some(format!("MCP server running ({detail})"))
    }

    /// Start the browser-owned MCP server (M3-61).
    pub fn start_mcp_server(&mut self, config: McpServerConfig) -> Result<(), McpSessionError> {
        if self.mcp_server.is_some() {
            return Err(McpSessionError::InvalidConfig(
                "an MCP server is already running".to_string(),
            ));
        }
        let server = RunningMcpServer::start(config)?;
        self.mcp_server = Some(server);
        log::info!("MCP server started");
        self.request_redraw();
        Ok(())
    }

    /// Stop the running MCP server (M3-61). One action: clears
    /// the status indicator and any approval prompt, then stops
    /// the transport and joins its thread.
    pub fn stop_mcp_server(&mut self) -> bool {
        let Some(mut server) = self.mcp_server.take() else {
            return false;
        };
        server.stop();
        self.shown_approval = None;
        log::info!("MCP server stopped");
        self.request_redraw();
        true
    }

    /// Poll the MCP server: forget a server whose transport ended
    /// on its own, and bring the approval prompt in line with the
    /// oldest pending Ask. Returns whether anything visible
    /// changed.
    pub fn service_mcp(&mut self, now: Instant) -> bool {
        let mut changed = false;
        if self
            .mcp_server
            .as_ref()
            .is_some_and(|server| !server.is_running())
        {
            if let Some(mut server) = self.mcp_server.take() {
                server.stop();
            }
            self.shown_approval = None;
            changed = true;
        }
        if self.sync_approval_prompt(now) {
            changed = true;
        }
        changed
    }

    /// The approval prompt on screen, if any (M3-61).
    #[must_use]
    pub fn approval_prompt(&self) -> Option<&PendingApproval> {
        self.shown_approval.as_ref().map(|shown| &shown.approval)
    }

    /// Answer the shown approval prompt as the window key handler
    /// does: `allow` grants, `false` refuses. Obeys the same
    /// arming delay; returns whether a prompt key was consumed.
    pub fn answer_approval(&mut self, allow: bool, now: Instant) -> bool {
        let code = if allow { KeyCode::KeyY } else { KeyCode::KeyN };
        self.approval_key(code, false, now)
    }

    /// Handle `KeyCode::Escape` in the current shell mode; returns
    /// `true` when the caller should exit the event loop.
    pub fn handle_escape_key(&mut self) -> bool {
        if self.shown_permissions.is_some() {
            // The permissions view closes before the window (M3-36).
            self.shown_permissions = None;
            self.request_redraw();
            false
        } else if self.mode == ChromeMode::Normal && self.navigation_in_flight {
            self.stop_loading();
            false
        } else if self.mode == ChromeMode::Normal && self.field_focused {
            // Escape leaves the field (M3-55) before
            // it may close the window.
            self.press_field_key(spiral_core::FieldKey::Blur);
            self.request_redraw();
            false
        } else if self.mode == ChromeMode::Normal && self.active_download.is_some() {
            // Escape cancels a running download before it
            // may close the window (M3-63).
            self.cancel_download();
            false
        } else if self.mode == ChromeMode::Normal {
            true
        } else {
            self.cancel_chrome();
            false
        }
    }

    /// Stop an in-flight navigation or unresponsive page (M3-60).
    /// Returns whether a navigation was in flight and stopped.
    pub fn stop_loading(&mut self) -> bool {
        if !self.navigation_in_flight {
            return false;
        }
        self.navigation_in_flight = false;
        self.pending_generation = None;
        self.early_presented_generation = None;
        self.nav_generation += 1;
        self.loading_history = false;
        self.pending_history_index = None;
        self.pending_history_scroll = None;
        let retry_pending = self.pending_url.is_some();
        let target_url = self.current_url_or_pending();
        self.pending_url = None;
        self.status_line = "Stopped".to_string();
        if let Some(cmd) = &self.host_cmd {
            if cmd.send(HostCommand::Stop).is_err() {
                log::error!("renderer host unavailable to stop navigation");
            }
        }
        let html = "<!doctype html><html><head><title>Stopped</title></head>\
            <body style=\"font-family:sans-serif;padding:24px\">\
            <h1>Loading stopped</h1>\
            <p>The page did not finish loading.</p>\
            <p>Press Cmd+R / Ctrl+R or click Reload to try again.</p>\
            </body></html>";
        self.show_built_in(&target_url, html);
        self.failure_shown = true;
        self.retry_failed_load = retry_pending;
        self.request_redraw();
        true
    }

    /// Trusted-surface page loads through the shell's own
    /// session so far (the isolation counting seam: every
    /// fixture/`about:` load increments it, so a remote
    /// navigation that leaves it unchanged proves network
    /// bytes never entered the shell session).
    pub fn session_page_loads(&self) -> usize {
        self.session_page_loads
    }

    /// Whether a remote navigation worker is in flight.
    pub fn navigation_in_flight(&self) -> bool {
        self.navigation_in_flight
    }

    /// Failure of the most recent remote navigation, if any.
    pub fn navigation_error(&self) -> Option<&str> {
        self.navigation_error.as_deref()
    }

    /// Trusted-load history bookkeeping (M3-54 round 4):
    /// a trusted load that IS the pending history load
    /// (matching pending entry URL) keeps the transactional
    /// flags so `record_navigation_entry` commits in place;
    /// any other trusted load supersedes it (flags cleared,
    /// fresh entry pushed). Fresh trusted loads also reset
    /// scroll; history loads keep theirs.
    fn trusted_load_bookkeeping(&mut self, loading_url: &str) {
        if self.pending_entry_url.as_deref() != Some(loading_url) {
            self.loading_history = false;
            self.pending_history_index = None;
            self.pending_history_scroll = None;
        }
        if self.pending_history_scroll.is_none() {
            self.scroll_y = 0.0;
        }
    }

    /// Load a corpus fixture as the current page (no fetch),
    /// record it in history, and present its frame.
    fn open_fixture(&mut self, fixture: &'static FixturePage) -> WindowResult<()> {
        self.field_focused = false;
        self.sync_ime();
        self.session
            .load_document(fixture.url, fixture.html)
            .map_err(|err| WindowError::Session(err.to_string()))?;
        self.session_page_loads += 1;
        self.save_history_scroll();
        // Opening a trusted page invalidates any in-flight
        // remote navigation: its frame must not overwrite this.
        self.nav_generation += 1;
        self.pending_generation = None;
        self.navigation_in_flight = false;
        self.pending_scroll = None;
        self.pending_resize = None;
        self.failure_shown = false;
        self.retry_failed_load = false;
        let load_url = fixture.url.to_string();
        self.trusted_load_bookkeeping(&load_url);
        self.leave_remote_page();
        self.download_offer = None;
        self.fixture = fixture;
        self.kind = PageKind::Fixture;
        self.remote_url = None;
        self.remote_title = None;
        self.pending_url = None;
        self.refresh_frame()?;
        self.record_history();
        let entry_url = fixture.url.to_string();
        self.record_navigation_entry(&entry_url, None);
        let current = self.current_url().to_string();
        self.ui.set_url_bar(&current);
        self.mode = ChromeMode::Normal;
        self.chrome_text.clear();
        Ok(())
    }

    /// Cut off the remote page a trusted one is replacing. The host
    /// does it, in order after any navigation still in flight.
    fn leave_remote_page(&self) {
        if let Some(cmd) = &self.host_cmd {
            if cmd.send(HostCommand::LeavePage).is_err() {
                log::error!("renderer host unavailable to leave the page");
            }
        }
    }

    /// Navigate to `url`.
    ///
    /// Trusted surfaces (fixture corpus, `about:`) stay
    /// in-process. Every other URL is classified per-site: the
    /// navigation is handed to a worker thread that owns the
    /// `RendererHost`, awaits the renderer's frame off the
    /// event loop, and posts it back; this call returns
    /// immediately and the previous frame stays presented
    /// until [`ShellApp::poll_renderer`] collects the result.
    pub fn navigate_to(&mut self, url: &str) -> WindowResult<()> {
        self.navigate_to_initiated(url, None)
    }

    fn navigate_to_initiated(&mut self, url: &str, initiator: Option<String>) -> WindowResult<()> {
        self.field_focused = false;
        self.sync_ime();
        self.navigation_error = None;
        self.status_line.clear();
        if self.active_download.is_none() {
            self.last_download = None;
            self.download_status = None;
        }
        if let Some(name) = url
            .strip_prefix("spiral-fixture://")
            .map(|rest| rest.trim_end_matches('/'))
        {
            return match fixture_by_name(name) {
                Some(fixture) => self.open_fixture(fixture),
                None => Err(WindowError::Navigate(format!("unknown fixture {url:?}"))),
            };
        }
        if classify_url(url, &crate::renderer_host::shared_trusted_hosts())
            == IsolationClass::SharedTrusted
        {
            // `about:` pages: trusted in-process surfaces.
            self.session_page_loads += 1;
            self.nav_generation += 1;
            self.pending_generation = None;
            self.navigation_in_flight = false;
            self.pending_scroll = None;
            self.pending_resize = None;
            self.failure_shown = false;
            self.retry_failed_load = false;
            self.save_history_scroll();
            self.trusted_load_bookkeeping(url);
            self.leave_remote_page();
            self.download_offer = None;
            self.kind = PageKind::Fixture;
            self.remote_url = None;
            self.remote_title = None;
            self.pending_url = None;
            self.session
                .load_document(
                    url,
                    "<html><head><title></title></head><body></body></html>",
                )
                .map_err(|err| WindowError::Session(err.to_string()))?;
            self.refresh_frame()?;
            self.record_history();
            self.record_navigation_entry(url, None);
            let current = self.current_url().to_string();
            self.ui.set_url_bar(&current);
            self.mode = ChromeMode::Normal;
            self.chrome_text.clear();
            return Ok(());
        }
        // Remote navigation: collect any finished result
        // first, then hand the URL to the host worker. The
        // event loop never waits on the fetch or the render.
        let _ = self.poll_frames();
        if self.navigation_in_flight {
            return Err(WindowError::Navigate(
                "a navigation is already in progress".to_string(),
            ));
        }
        self.save_history_scroll();
        let Some(cmd) = &self.host_cmd else {
            return Err(WindowError::Session(
                "renderer host unavailable".to_string(),
            ));
        };
        let viewport = (
            self.viewport.0,
            (self.viewport.1 - STATUS_HEIGHT).max(1.0),
            self.scale_factor,
        );
        self.pending_entry_url = Some(url.to_string());
        self.pending_initiator = initiator.clone();
        self.pending_scroll = None;
        self.pending_resize = None;
        self.failure_shown = false;
        self.retry_failed_load = false;
        self.scroll_y = 0.0;
        self.page_height = 0.0;
        self.nav_generation += 1;
        let generation = self.nav_generation;
        cmd.send(HostCommand::Navigate {
            generation,
            url: url.to_string(),
            viewport,
            initiator: initiator.clone(),
        })
        .map_err(|_| WindowError::Session("renderer host unavailable".to_string()))?;
        self.pending_generation = Some(generation);
        self.navigation_in_flight = true;
        self.download_offer = None;
        self.pending_url = Some(url.to_string());
        self.kind = PageKind::Remote;
        self.remote_find_status = (0, 0);
        self.ui.set_url_bar(url);
        self.mode = ChromeMode::Normal;
        self.chrome_text.clear();
        Ok(())
    }

    fn save_history_scroll(&mut self) {
        if let Some(index) = self.history_index {
            if let Some(entry) = self.history_stack.get_mut(index) {
                entry.scroll_y = self.scroll_y;
            }
        }
    }

    /// Record a presented page in the back/forward stack
    /// (M3-54): push (truncating forward entries) for a
    /// fresh navigation, or update the current entry for
    /// a history traversal/reload load.
    fn record_navigation_entry(&mut self, url: &str, initiator: Option<String>) {
        if self.loading_history {
            if let Some(index) = self.pending_history_index.take() {
                self.history_index = Some(index);
            }
            if let Some(index) = self.history_index {
                if let Some(entry) = self.history_stack.get_mut(index) {
                    entry.url = url.to_string();
                }
            }
            self.loading_history = false;
            return;
        }
        if let Some(index) = self.history_index {
            self.history_stack.truncate(index + 1);
        }
        self.history_stack.push(HistoryEntry {
            url: url.to_string(),
            initiator,
            scroll_y: self.scroll_y,
        });
        self.history_index = Some(self.history_stack.len() - 1);
    }

    /// Whether back navigation is available.
    #[must_use]
    pub fn can_go_back(&self) -> bool {
        self.history_index.is_some_and(|index| index > 0)
    }

    /// Whether forward navigation is available.
    #[must_use]
    pub fn can_go_forward(&self) -> bool {
        self.history_index
            .is_some_and(|index| index + 1 < self.history_stack.len())
    }

    fn load_history_entry(&mut self, index: usize) -> bool {
        if self.navigation_in_flight {
            return false;
        }
        let Some(entry) = self.history_stack.get(index).cloned() else {
            return false;
        };
        // Scheme re-check (round 2): history entries are
        // browser-recorded, but never replay a scheme a
        // page-started navigation would refuse.
        let scheme_ok = spiral_core::Url::parse(&entry.url).is_ok_and(|parsed| {
            matches!(
                parsed.scheme(),
                "http" | "https" | "about" | "spiral-fixture"
            )
        });
        if !scheme_ok {
            return false;
        }
        self.save_history_scroll();
        self.pending_entry_url = Some(entry.url.clone());
        self.loading_history = true;
        self.pending_history_index = Some(index);
        self.pending_history_scroll = Some(entry.scroll_y);
        if self
            .navigate_to_initiated(&entry.url, entry.initiator.clone())
            .is_err()
        {
            self.loading_history = false;
            self.pending_history_index = None;
            self.pending_history_scroll = None;
            return false;
        }
        if self.kind == PageKind::Fixture {
            // Trusted loads finish synchronously: the
            // index committed in record_navigation_entry;
            // restore the saved scroll now (remote loads
            // restore it when their frame is adopted).
            self.pending_history_scroll = None;
            self.scroll_to(entry.scroll_y);
        }
        true
    }

    /// Go back one entry, restoring its scroll offset.
    pub fn go_back(&mut self) -> bool {
        let Some(index) = self.history_index else {
            return false;
        };
        if index == 0 {
            return false;
        }
        self.load_history_entry(index - 1)
    }

    /// Go forward one entry, restoring its scroll offset.
    pub fn go_forward(&mut self) -> bool {
        let Some(index) = self.history_index else {
            return false;
        };
        if index + 1 >= self.history_stack.len() {
            return false;
        }
        self.load_history_entry(index + 1)
    }

    /// Height available to the page itself: the full
    /// logical viewport minus the status strip on remote
    /// pages (M3-54 round 2), so the strip never hides
    /// the last rows of content.
    fn effective_height(&self) -> f32 {
        if self.shows_status_strip() {
            (self.viewport.1 - STATUS_HEIGHT).max(1.0)
        } else {
            self.viewport.1
        }
    }

    /// Whether the bottom status strip is shown: on remote pages,
    /// and while the MCP server runs so the window can say so and
    /// offer one stop action (M3-61).
    fn shows_status_strip(&self) -> bool {
        self.kind == PageKind::Remote
            || self.mcp_server_running()
            || self.active_download.is_some()
            || self.last_download.is_some()
    }

    /// The viewport triple sent to a renderer (logical
    /// size after the strip subtraction, display scale).
    fn page_viewport(&self) -> (f32, f32, f32) {
        (self.viewport.0, self.effective_height(), self.scale_factor)
    }

    /// Clamp a desired scroll offset to the reported
    /// page height and current viewport (M3-53): the
    /// browser-side copy of the renderer's clamp.
    fn clamp_scroll(&self, y: f32) -> f32 {
        if !y.is_finite() {
            return 0.0;
        }
        let max_scroll = (self.page_height - self.effective_height()).max(0.0);
        y.clamp(0.0, max_scroll)
    }

    /// Current vertical scroll offset in logical pixels.
    #[must_use]
    pub fn scroll_offset(&self) -> f32 {
        self.scroll_y
    }

    /// Last renderer-reported page height in logical
    /// pixels (0 before any remote frame lands).
    #[must_use]
    pub fn page_height(&self) -> f32 {
        self.page_height
    }

    /// Current logical viewport size and display scale.
    #[must_use]
    pub fn viewport_size(&self) -> (f32, f32, f32) {
        (self.viewport.0, self.viewport.1, self.scale_factor)
    }

    /// Scroll the presented remote page so `y` (logical
    /// pixels) is at the viewport top, clamped to the
    /// reported page height (M3-53). The repaint arrives
    /// as a view frame; poll with [`Self::poll_renderer`].
    pub fn scroll_to(&mut self, y: f32) {
        let target = self.clamp_scroll(y);
        if target == self.scroll_y {
            return;
        }
        self.scroll_y = target;
        match self.kind {
            PageKind::Remote => {
                self.send_view_command(HostCommand::Scroll {
                    scroll_y: target,
                    generation: 0,
                });
            }
            PageKind::Fixture => {
                // Trusted surfaces repaint here in the
                // shell session at the new slice (M3-54).
                if let Err(err) = self.refresh_frame() {
                    log::error!("trusted scroll repaint failed: {err}");
                }
            }
        }
    }

    /// Scroll by `dy` logical pixels (positive down).
    pub fn scroll_by(&mut self, dy: f32) {
        let target = self.scroll_y + dy;
        self.scroll_to(target);
    }

    /// Scroll one viewport page down.
    pub fn page_down(&mut self) {
        self.scroll_by(self.effective_height());
    }

    /// Scroll one viewport page up.
    pub fn page_up(&mut self) {
        self.scroll_by(-self.effective_height());
    }

    /// Resize the viewport (logical size + display
    /// scale, M3-53) and ask the renderer to relayout
    /// and repaint. Invalid dimensions are ignored.
    pub fn resize_to(&mut self, width: f32, height: f32, scale: f32) {
        if !width.is_finite() || !height.is_finite() || width <= 0.0 || height <= 0.0 {
            return;
        }
        let scale = if scale.is_finite() && scale > 0.0 {
            scale
        } else {
            self.scale_factor
        };
        self.viewport = (width, height);
        self.scale_factor = scale;
        self.scroll_y = self.clamp_scroll(self.scroll_y);
        match self.kind {
            PageKind::Remote => {
                let (page_w, page_h, page_scale) = self.page_viewport();
                self.send_view_command(HostCommand::Resize {
                    width: page_w,
                    height: page_h,
                    scale: page_scale,
                    generation: 0,
                });
            }
            PageKind::Fixture => {
                if let Err(err) = self.refresh_frame() {
                    log::error!("trusted resize repaint failed: {err}");
                }
            }
        }
    }

    /// Whether logical point `(x, y)` falls in the
    /// bottom status strip (M3-54 chrome).
    fn in_status_strip(&self, _x: f32, y: f32) -> bool {
        y >= self.viewport.1 - STATUS_HEIGHT && y < self.viewport.1
    }

    /// The status-strip button under logical `x`, if any:
    /// fixed zones matching the strip's rendered labels.
    fn status_action_at(&self, x: f32, y: f32) -> Option<&'static str> {
        if !self.in_status_strip(x, y) {
            return None;
        }
        match x {
            4.0..76.0 => Some("Back"),
            80.0..164.0 => Some("Forward"),
            168.0..244.0 => Some(if self.navigation_in_flight {
                "Stop"
            } else {
                "Reload"
            }),
            248.0..312.0 if self.mcp_server_running() => Some("Stop MCP"),
            248.0..312.0 if self.active_download.is_some() => Some("Cancel"),
            316.0..384.0 if self.mcp_server_running() && self.active_download.is_some() => {
                Some("Cancel")
            }
            _ => None,
        }
    }

    /// The link destination shown in the status strip:
    /// the hovered link, else the presented page's URL.
    #[must_use]
    pub fn status_line(&self) -> &str {
        if let Some(status) = &self.download_status {
            return status;
        }
        if self.status_line.is_empty() {
            self.current_url()
        } else {
            &self.status_line
        }
    }

    fn update_cursor(&self) {
        if let Some(state) = &self.surface_state {
            let pointer = !self.status_line.is_empty()
                || self.in_status_strip(self.cursor_pos.0, self.cursor_pos.1);
            state.window.set_cursor(if pointer {
                CursorIcon::Pointer
            } else {
                CursorIcon::Default
            });
        }
    }

    /// Consume hover answers posted by the host worker
    /// (M3-54): latest link wins, then any coalesced
    /// pending point is sent.
    fn drain_hover(&mut self) -> bool {
        let mut any = false;
        while let Ok(url) = self.hover_rx.try_recv() {
            any = true;
            self.hover_outstanding = false;
            // Stale replies (pointer left or moved to a
            // strip zone since) never overwrite the status.
            let fresh = self.hover_reply_point == Some(self.cursor_pos);
            self.hover_reply_point = None;
            if fresh {
                self.status_line = url.unwrap_or_default();
            }
            self.update_cursor();
            if let Some((x, y)) = self.pending_hover.take() {
                self.send_hover(x, y);
            }
        }
        any
    }

    fn send_hover(&mut self, x: f32, y: f32) {
        let sent = self
            .host_cmd
            .as_ref()
            .is_some_and(|cmd_tx| cmd_tx.send(HostCommand::Hover { x, y }).is_ok());
        if sent {
            self.hover_outstanding = true;
            self.hover_reply_point = Some((x, y));
        }
    }

    /// Pointer moved over the presented page at
    /// viewport-logical `(x, y)` (M3-54): strip zones
    /// answer locally, remote pages are asked (coalesced
    /// to one outstanding exchange).
    pub fn hover_at(&mut self, x: f32, y: f32) {
        self.cursor_pos = (x, y);
        if self.shown_prompt.is_some()
            || self.shown_approval.is_some()
            || self.shown_permissions.is_some()
        {
            return;
        }
        if let Some(label) = self.status_action_at(x, y) {
            self.status_line = label.to_string();
            self.update_cursor();
            return;
        }
        if self.kind != PageKind::Remote || self.navigation_in_flight {
            self.status_line.clear();
            self.update_cursor();
            return;
        }
        if self.hover_outstanding {
            self.pending_hover = Some((x, y));
            return;
        }
        self.send_hover(x, y);
    }

    /// Drive one form-field interaction (M3-55) through
    /// the worker and present its outcome: a repaint
    /// replaces pixels only, a submission adopts as a
    /// navigation (history entry recorded by `adopt_frame`
    /// from the worker-validated URL/initiator). Returns
    /// whether the field handled the input. Blocking
    /// briefly on the worker reply, like find (local IPC).
    fn send_field(&mut self, message: spiral_core::BrowserToRenderer) -> bool {
        if self.kind != PageKind::Remote || self.navigation_in_flight {
            return false;
        }
        let Some(cmd) = &self.host_cmd else {
            return false;
        };
        let generation = self.nav_generation + 1;
        let (reply_tx, reply_rx) = std::sync::mpsc::channel();
        let sent = cmd.send(HostCommand::Field {
            message: IPCMessage::BrowserToRenderer(message),
            scroll_y: self.scroll_y,
            viewport: self.page_viewport(),
            generation,
            reply: reply_tx,
        });
        if sent.is_err() {
            return false;
        }
        match reply_rx.recv_timeout(Duration::from_secs(35)) {
            Ok(reply) => {
                if let Some((kind, err)) = reply.crashed {
                    self.show_crash_failure(&err, kind);
                    return true;
                }
                let was_focused = self.field_focused;
                self.field_focused = reply.focused;
                self.sync_ime();
                let handled = reply.handled;
                if reply.submitting {
                    self.save_history_scroll();
                    self.nav_generation = generation;
                    self.pending_generation = Some(generation);
                    self.navigation_in_flight = true;
                    return handled;
                }
                if let Some(frame) = reply.frame {
                    self.adopt_frame(frame, false);
                    self.request_redraw();
                } else if was_focused && !self.field_focused {
                    // Blurred by clicking non-interactive page
                    // (round 2): repaint so the focus ring goes.
                    self.send_view_command(HostCommand::Scroll {
                        scroll_y: self.scroll_y,
                        generation: 0,
                    });
                }
                handled
            }
            Err(_) => false,
        }
    }

    /// Type committed text into the focused page field
    /// (M3-55): system IME commits and paste land here.
    pub fn type_into_field(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        self.send_field(spiral_core::BrowserToRenderer::FieldText {
            tab_id: SHELL_TAB_ID,
            text: text.to_string(),
        });
    }

    /// Press a named key in the focused page field (M3-55).
    pub fn press_field_key(&mut self, key: spiral_core::FieldKey) {
        self.send_field(spiral_core::BrowserToRenderer::FieldKey {
            tab_id: SHELL_TAB_ID,
            key,
        });
    }

    /// Whether a page field currently holds focus (M3-55).
    #[must_use]
    pub fn field_focused(&self) -> bool {
        self.field_focused
    }

    /// Keep the platform IME enabled exactly while text
    /// entry is live (page field or a chrome editor), so
    /// layouts/IME/paste reach the same route (M3-55).
    fn sync_ime(&self) {
        if let Some(state) = &self.surface_state {
            let allowed = self.field_focused || self.mode != ChromeMode::Normal;
            state.window.set_ime_allowed(allowed);
        }
    }

    /// Pointer clicked at viewport-logical `(x, y)`
    /// (M3-54): strip buttons act locally; otherwise the
    /// renderer hit-tests and either navigates (link,
    /// with this page recorded as initiator) or misses.
    pub fn click_at(&mut self, x: f32, y: f32) {
        self.cursor_pos = (x, y);
        if self.in_status_strip(x, y) && self.status_action_at(x, y) == Some("Stop MCP") {
            self.stop_mcp_server();
            return;
        }
        if self.shown_prompt.is_some()
            || self.shown_approval.is_some()
            || self.shown_permissions.is_some()
        {
            // A prompt owns the pointer while shown: clicks
            // must not hit the page beneath it.
            return;
        }
        if self.in_status_strip(x, y) && self.shows_status_strip() {
            match self.status_action_at(x, y) {
                Some("Back") => {
                    self.go_back();
                }
                Some("Forward") => {
                    self.go_forward();
                }
                Some("Stop") => {
                    self.stop_loading();
                }
                Some("Cancel") => {
                    self.cancel_download();
                }
                Some("Reload") => {
                    if let Err(err) = self.reload() {
                        log::error!("reload failed: {err}");
                    }
                }
                _ => {}
            }
            return;
        }
        self.poll_frames();
        if self.kind != PageKind::Remote || self.navigation_in_flight {
            return;
        }
        // Form controls first (M3-55): a handled field click
        // focuses/activates and repaints (or submits) inside
        // the field exchange; only unhandled clicks fall
        // through to the link path below.
        let handled = self.send_field(spiral_core::BrowserToRenderer::FieldClick {
            tab_id: SHELL_TAB_ID,
            x,
            y,
        });
        if handled {
            return;
        }
        // The clicked URL is recorded only from the worker's
        // validated outcome on failure (round 4), never from
        // the renderer's hover answer.
        self.save_history_scroll();
        let Some(cmd) = &self.host_cmd else {
            return;
        };
        self.nav_generation += 1;
        let generation = self.nav_generation;
        self.pending_generation = Some(generation);
        self.navigation_in_flight = true;
        let viewport = self.page_viewport();
        if cmd
            .send(HostCommand::Click {
                generation,
                x,
                y,
                viewport,
            })
            .is_err()
        {
            self.navigation_in_flight = false;
            self.pending_generation = None;
            log::error!("click: host worker unavailable");
        }
    }

    /// The rendered status-strip pixels (cached by its
    /// inputs): buttons plus the status text.
    pub fn status_strip_pixels(&mut self) -> Option<(Vec<Rgba>, u32, u32)> {
        if !self.shows_status_strip() {
            return None;
        }
        let can_back = self.can_go_back();
        let can_forward = self.can_go_forward();
        let loading = self.navigation_in_flight;
        let download_active = self.active_download.is_some();
        let text = self.status_line().to_string();
        let mcp = self.mcp_server_status();
        let key = (
            text.clone(),
            can_back,
            can_forward,
            loading,
            download_active,
            mcp.clone(),
            (self.viewport.0, self.viewport.1, self.scale_factor),
        );
        if let Some((cached_key, frame)) = &self.status_cache {
            if *cached_key == key {
                return Some((frame.pixels().to_vec(), frame.width(), frame.height()));
            }
        }
        let dim = |enabled: bool| if enabled { "#111111" } else { "#999999" };
        let action_label = if loading { "Stop" } else { "Reload" };
        let escaped = text
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;");
        let stop_mcp = if mcp.is_some() {
            "<span style=\"color:#111111;padding-left:12px\">Stop MCP</span>"
        } else {
            ""
        };
        let cancel_control = if download_active {
            "<span style=\"color:#111111;padding-left:12px\">Cancel</span>"
        } else {
            ""
        };
        let mcp_controls = mcp
            .as_ref()
            .map(|label| {
                format!(
                    "<span style=\"padding-left:12px\">{}</span>",
                    label
                        .replace('&', "&amp;")
                        .replace('<', "&lt;")
                        .replace('>', "&gt;")
                )
            })
            .unwrap_or_default();
        let html = format!(
            "<div style=\"height:{STATUS_HEIGHT}px;background-color:#eeeeee;color:#111111;\
             font-size:13px;padding:6px\">\
             <span style=\"color:{}\">&lt; Back</span>\
             <span style=\"color:{};padding-left:12px\">Forward &gt;</span>\
             <span style=\"color:#111111;padding-left:12px\">{action_label}</span>\
             {stop_mcp}{cancel_control}{mcp_controls}\
             <span style=\"padding-left:12px\">{escaped}</span></div>",
            dim(can_back),
            dim(can_forward),
        );
        let dom = spiral_fmt::parse_html(&html).ok()?;
        let rendered = render_dom_frame_view(
            &dom,
            &spiral_fmt::Stylesheet::default(),
            &RenderImages::default(),
            &PageView {
                width: self.viewport.0,
                height: STATUS_HEIGHT,
                scroll_y: 0.0,
                scale: self.scale_factor,
                fragment: None,
            },
        )
        .ok()?;
        let frame = rendered.renderer;
        let pixels = frame.pixels().to_vec();
        let size = (frame.width(), frame.height());
        self.status_cache = Some((key, frame));
        Some((pixels, size.0, size.1))
    }

    /// Send a scroll/resize view command, coalescing
    /// bursts (M3-53 round 1): while one request is
    /// outstanding only the latest target per kind is
    /// kept, and it is sent when the answer lands (see
    /// `poll_frames`), so replies can never arrive out
    /// of order against a newer optimistic offset.
    fn send_view_command(&mut self, cmd: HostCommand) {
        if self.view_outstanding > 0 {
            match &cmd {
                HostCommand::Scroll { scroll_y, .. } => self.pending_scroll = Some(*scroll_y),
                HostCommand::Resize {
                    width,
                    height,
                    scale,
                    ..
                } => self.pending_resize = Some((*width, *height, *scale)),
                _ => {}
            }
            return;
        }
        self.dispatch_view_command(cmd);
    }

    fn dispatch_view_command(&mut self, cmd: HostCommand) {
        let generation = VIEW_TAG | self.nav_generation;
        let cmd = match cmd {
            HostCommand::Scroll { scroll_y, .. } => HostCommand::Scroll {
                scroll_y,
                generation,
            },
            HostCommand::Resize {
                width,
                height,
                scale,
                ..
            } => HostCommand::Resize {
                width,
                height,
                scale,
                generation,
            },
            other => other,
        };
        let sent = self
            .host_cmd
            .as_ref()
            .is_some_and(|cmd_tx| cmd_tx.send(cmd).is_ok());
        if sent {
            self.view_outstanding += 1;
        } else {
            log::error!("view command: host worker unavailable");
        }
    }

    /// Send the latest pending view target, if any and
    /// nothing is outstanding (resize before scroll: the
    /// scroll then applies to the new viewport).
    fn flush_pending_view(&mut self) {
        if self.view_outstanding > 0 {
            return;
        }
        if let Some((width, height, scale)) = self.pending_resize.take() {
            self.dispatch_view_command(HostCommand::Resize {
                width,
                height,
                scale,
                generation: 0,
            });
        } else if let Some(scroll_y) = self.pending_scroll.take() {
            self.dispatch_view_command(HostCommand::Scroll {
                scroll_y,
                generation: 0,
            });
        }
    }

    /// Present one validated remote frame. Navigation
    /// frames also move the chrome (url/title/history);
    /// view frames (scroll/resize/find repaints) only
    /// replace the pixels and the scroll facts.
    fn adopt_frame(&mut self, frame: PresentedFrame, navigation: bool) -> bool {
        if navigation {
            // A new page has no focused field (round 2):
            // never route keys into a stale focus.
            self.field_focused = false;
            self.sync_ime();
        }
        match frame_to_renderer(frame.width, frame.height, &frame.rgba) {
            Ok(renderer) => {
                self.frame = renderer;
                self.page_height = if frame.page_height.is_finite() && frame.page_height > 0.0 {
                    frame.page_height
                } else {
                    0.0
                };
                // While a newer scroll target is pending,
                // keep the optimistic offset (round 2): this
                // older reply must not rewind it and lose
                // the distance built up since it was sent.
                if navigation || self.pending_scroll.is_none() {
                    self.scroll_y = self.clamp_scroll(frame.scroll_y);
                }
                if navigation {
                    self.failure_shown = false;
                    self.retry_failed_load = false;
                    let entry_url = frame
                        .requested_url
                        .clone()
                        .or_else(|| self.pending_entry_url.take())
                        .unwrap_or_else(|| frame.url.clone());
                    let entry_initiator = frame
                        .initiator
                        .clone()
                        .or_else(|| self.pending_initiator.take());
                    self.record_navigation_entry(&entry_url, entry_initiator);
                    self.remote_url = Some(frame.url.clone());
                    self.remote_title = Some(frame.title.clone());
                    self.pending_url = None;
                    self.remote_find_status = (0, 0);
                    self.record_history_for(&frame.url, &frame.title);
                    self.ui.set_url_bar(&frame.url);
                    // A find typed while this navigation
                    // was in flight re-runs against the
                    // new page now that it has landed.
                    if self.mode == ChromeMode::Find && !self.chrome_text.is_empty() {
                        let query = self.chrome_text.clone();
                        let _ = self.find_text(&query);
                    }
                    if let Some(saved) = self.pending_history_scroll.take() {
                        self.scroll_to(saved);
                    }
                }
                true
            }
            Err(err) => {
                if navigation {
                    self.show_failure(&worker_error("refusing renderer frame", &err), None, true);
                } else {
                    log::error!("refusing renderer view frame: {err}");
                }
                false
            }
        }
    }

    /// Drain finished remote frames: navigation results
    /// (generation-tagged) and view repaints (M3-53).
    /// Returns whether any frame was presented.
    fn poll_frames(&mut self) -> bool {
        let mut presented = false;
        loop {
            match self.frame_rx.try_recv() {
                Ok((generation, result)) if generation == FIND_GENERATION => {
                    // Find repaint (not counted outstanding):
                    // adopt only for the page still presented.
                    if !self.navigation_in_flight
                        && self.kind == PageKind::Remote
                        && !self.failure_shown
                    {
                        if let Ok(frame) = result {
                            if self.remote_url.as_deref() == Some(frame.url.as_str()) {
                                presented |= self.adopt_frame(frame, false);
                            }
                        }
                    }
                }
                Ok((generation, result)) if generation == CLICK_REPAINT_GENERATION => {
                    // Click-listener repaint (M3-71): forwarded
                    // ahead of the click's own generation result,
                    // while the click exchange still holds
                    // `navigation_in_flight`. Adopting it must not
                    // wait for that flag to clear (the click
                    // result is processed next, and no later pump
                    // recovers the paint: the mutation already
                    // synced renderer-side, so a pump runs
                    // nothing). Adopt only for the page still
                    // presented; a repaint whose URL has been
                    // superseded is dropped. This tag never
                    // clears `pump_outstanding`: it is not a pump
                    // reply.
                    if self.kind == PageKind::Remote && !self.failure_shown {
                        if let Ok(frame) = result {
                            if self.remote_url.as_deref() == Some(frame.url.as_str()) {
                                presented |= self.adopt_frame(frame, false);
                            }
                        }
                    }
                }
                Ok((generation, result)) if generation == PUMP_GENERATION => {
                    // Retained-loop repaint (M3-71): adopt for
                    // the page still presented, clearing the
                    // outstanding flag either way. Deliberately
                    // not gated on `navigation_in_flight`: a
                    // pump queued just before a click exchange
                    // posts its frame ahead of the click
                    // result, while the click still holds the
                    // flag (the field probe blocks the shell
                    // thread while the single-threaded worker
                    // finishes the pump first). Dropping that
                    // frame loses the paint for good — the
                    // renderer already synced the mutated DOM
                    // back, so later pumps run nothing and
                    // report no change. The URL guard still
                    // drops a pump repaint for a superseded
                    // page (a different URL than the presented
                    // one), and the worker posts replies in
                    // command order, so an older pump frame is
                    // never queued behind the newer page's
                    // frame.
                    self.pump_outstanding = false;
                    if self.kind == PageKind::Remote && !self.failure_shown {
                        if let Ok(frame) = result {
                            if self.remote_url.as_deref() == Some(frame.url.as_str()) {
                                presented |= self.adopt_frame(frame, false);
                            }
                        }
                    }
                }
                Ok((generation, result)) if generation == CRASH_GENERATION => {
                    if self.kind == PageKind::Remote
                        && !self.navigation_in_flight
                        && !self.failure_shown
                    {
                        if let Err(FrameFailure::Crash { kind, error }) = result {
                            self.show_crash_failure(&error, kind);
                            presented = true;
                        }
                    }
                }
                Ok((generation, result)) if generation & EARLY_TAG != 0 => {
                    // Early first-paint frame (M3-87, ADR
                    // 0050): adopt as the navigation's page
                    // (chrome/history/scroll facts) while the
                    // navigation stays marked in flight until
                    // settle, so Stop still works and no second
                    // navigation can race the settling load.
                    let dispatched_for = generation & !EARLY_TAG;
                    if self.pending_generation == Some(dispatched_for)
                        && self.navigation_in_flight
                        && self.kind == PageKind::Remote
                        && !self.failure_shown
                    {
                        match result {
                            Ok(frame) => {
                                if self.adopt_frame(frame, true) {
                                    self.early_presented_generation = Some(dispatched_for);
                                    presented = true;
                                }
                            }
                            Err(_) => {
                                log::warn!(
                                    "early frame for navigation generation {dispatched_for} carried no frame"
                                );
                            }
                        }
                    }
                }
                Ok((generation, result)) if generation & SETTLED_TAG != 0 => {
                    // Settled repaint (M3-87): pixels/scroll
                    // facts only, for the page whose early
                    // frame is presented and whose navigation
                    // is still settling.
                    let dispatched_for = generation & !SETTLED_TAG;
                    if self.pending_generation == Some(dispatched_for)
                        && self.early_presented_generation == Some(dispatched_for)
                        && self.kind == PageKind::Remote
                        && !self.failure_shown
                    {
                        if let Ok(frame) = result {
                            if self.remote_url.as_deref() == Some(frame.url.as_str()) {
                                presented |= self.adopt_frame(frame, false);
                            }
                        }
                    }
                }
                Ok((generation, result)) if generation & VIEW_TAG != 0 => {
                    self.view_outstanding = self.view_outstanding.saturating_sub(1);
                    // Adopt only the reply dispatched for the
                    // page still presented (round 2): a reply
                    // from before a navigation, a trusted-page
                    // switch, or a failure is dropped.
                    let dispatched_for = generation & !VIEW_TAG;
                    if dispatched_for == self.nav_generation
                        && self.kind == PageKind::Remote
                        && !self.navigation_in_flight
                        && !self.failure_shown
                    {
                        match result {
                            Ok(frame) => {
                                presented |= self.adopt_frame(frame, false);
                            }
                            Err(FrameFailure::Navigation(McpSessionError::NoMatch(_))) => {
                                // No renderer is attached to
                                // the presented page (M3-87
                                // review): its frame was kept
                                // when a settle timeout stopped
                                // the renderer, so there is
                                // nothing to repaint with and
                                // nothing to fail — the kept
                                // page simply stays as it is.
                                log::info!(
                                    "view repaint skipped: no renderer for the presented page"
                                );
                            }
                            Err(FrameFailure::Navigation(err)) => {
                                self.show_failure(&err, None, false);
                                presented = true;
                            }
                            Err(FrameFailure::Crash { kind, error }) => {
                                self.show_crash_failure(&error, kind);
                                presented = true;
                            }
                            Err(FrameFailure::Click { error, crash, .. }) => {
                                self.show_failure(&error, crash, false);
                                presented = true;
                            }
                        }
                    }
                }
                Ok((generation, result)) => {
                    if self.pending_generation != Some(generation) {
                        if self.early_presented_generation == Some(generation) {
                            self.early_presented_generation = None;
                        }
                        // A newer navigation (fixture/`about:`/remote)
                        // superseded this one while it was in flight:
                        // drop the stale result, keep the current page.
                        log::info!("dropping stale navigation result (generation {generation})");
                        continue;
                    }
                    self.navigation_in_flight = false;
                    self.pending_generation = None;
                    let early_presented = self.early_presented_generation == Some(generation);
                    if early_presented {
                        self.early_presented_generation = None;
                    }
                    match result {
                        Ok(frame) => {
                            if early_presented {
                                // The early frame already
                                // recorded this navigation
                                // (history entry, chrome):
                                // repaint pixels only, then
                                // re-run a find typed during
                                // the load, as adoption did.
                                presented |= self.adopt_frame(frame, false);
                                if self.mode == ChromeMode::Find && !self.chrome_text.is_empty() {
                                    let query = self.chrome_text.clone();
                                    let _ = self.find_text(&query);
                                }
                            } else {
                                presented |= self.adopt_frame(frame, true);
                            }
                        }
                        Err(FrameFailure::Navigation(McpSessionError::NoMatch(_))) => {
                            // Click miss/refusal (M3-54): the
                            // page simply stays presented.
                        }
                        Err(FrameFailure::Navigation(err)) => {
                            if early_presented {
                                // Settle failed after the page
                                // was presented (ADR 0050 point
                                // 6): keep it, loudly.
                                log::error!(
                                    "navigation settled with an error after its first frame was presented; keeping the presented page: {err}"
                                );
                            } else {
                                self.show_failure(&err, None, true);
                            }
                        }
                        Err(FrameFailure::Crash { kind, error }) => {
                            if early_presented && self.pending_initiator.is_none() {
                                // The early adoption consumed
                                // `pending_initiator` into the
                                // history entry it recorded
                                // (M3-87): restore it from
                                // there so the failure page's
                                // retry reloads with the same
                                // initiator, not as a typed
                                // navigation.
                                self.pending_initiator = self
                                    .history_index
                                    .and_then(|index| self.history_stack.get(index))
                                    .and_then(|entry| entry.initiator.clone());
                            }
                            self.show_failure(&error, Some(kind), true);
                        }
                        Err(FrameFailure::Click {
                            error,
                            crash,
                            url,
                            initiator,
                        }) => {
                            if early_presented && crash.is_none() {
                                // As for a navigation settle
                                // error above: the clicked page
                                // was already presented, so keep
                                // it and record no retry pending
                                // state for a page now on screen.
                                // A crash is different: the
                                // renderer is gone, so the
                                // failure page shows below.
                                log::error!(
                                    "click navigation settled with an error after its first frame was presented; keeping the presented page: {error}"
                                );
                            } else {
                                // Round 4: only a validated, attempted
                                // click records pending state (for the
                                // failure page/download offer/retry);
                                // misses and refusals carry neither
                                // and leave the reload target intact.
                                let retry_pending = url.is_some() && initiator.is_some();
                                if let (Some(url), Some(initiator)) = (url, initiator) {
                                    self.pending_url = Some(url.clone());
                                    self.pending_entry_url = Some(url);
                                    self.pending_initiator = Some(initiator);
                                }
                                if !matches!(error, McpSessionError::NoMatch(_)) {
                                    self.show_failure(&error, crash, retry_pending);
                                }
                            }
                        }
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    if self.navigation_in_flight {
                        self.navigation_in_flight = false;
                        self.pending_generation = None;
                        self.early_presented_generation = None;
                        self.show_failure(
                            &McpSessionError::Network(
                                "renderer host worker vanished without a result".to_string(),
                            ),
                            Some(CrashKind::ProcessStopped),
                            true,
                        );
                    }
                    break;
                }
            }
        }
        presented |= self.drain_hover();
        self.flush_pending_view();
        presented
    }

    /// Build a crash or crash-loop HTML page from a typed
    /// [`CrashKind`] classification (M3-60).
    fn crash_page(url: &str, kind: CrashKind) -> String {
        let (title, heading, detail, advice) = match kind {
            CrashKind::CrashLoop => (
                "Page kept crashing",
                "This page kept crashing",
                "The page process crashed repeatedly, so Spiral stopped restarting it.",
                "Try another address, or press Cmd+R / Ctrl+R later to try again.",
            ),
            CrashKind::ProcessStopped => (
                "Page stopped",
                "This page's process stopped",
                "The renderer process for this site exited unexpectedly.",
                "Press Cmd+R / Ctrl+R or click Reload to reload the page.",
            ),
        };
        let escaped_url = url
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;");
        format!(
            "<!doctype html><html><head><title>{title}</title></head>\
             <body style=\"font-family:sans-serif;padding:24px\">\
             <h1>{heading}</h1>\
             <p>{detail}</p>\
             <p>{advice}</p>\
             <p style=\"color:#666666;font-size:12px\">{escaped_url}</p>\
             </body></html>"
        )
    }

    /// Present a crash notice for an already-presented page, keeping
    /// its history entry intact for reload (M3-60).
    fn show_crash_failure(&mut self, err: &McpSessionError, kind: CrashKind) {
        self.show_failure(err, Some(kind), false);
    }

    /// The pending navigation brought no page: show the browser's
    /// own page saying why, or offering the file it brought.
    fn show_failure(
        &mut self,
        err: &McpSessionError,
        crash: Option<CrashKind>,
        retry_pending: bool,
    ) {
        self.failure_shown = true;
        self.retry_failed_load = retry_pending;
        self.pending_scroll = None;
        self.pending_resize = None;
        // Roll back the transactional history load (round 2):
        // the index never moved; pending entry url/initiator
        // stay for a retry (reload) of the failed load.
        self.loading_history = false;
        self.pending_history_index = None;
        self.pending_history_scroll = None;
        log::error!("navigation failed: {err}");
        self.navigation_error = Some(err.to_string());
        // The address the user went to, not one a renderer named.
        // A download error carries the validated target URL
        // from the worker (round 2): the offer must name the
        // file, never the page that linked to it.
        let url = match err {
            McpSessionError::Download { url, .. } => url.clone(),
            _ => self.current_url_or_pending(),
        };
        let html = if let McpSessionError::Download { filename, .. } = err {
            // The page current when the file navigation
            // failed offered it (the pending address is the
            // file itself): record it so the saved-file
            // re-fetch is judged under that page's document
            // context, not the file URL's (M3-56 round 2).
            let offered_from = self.current_url().to_string();
            let offer = DownloadOffer::new(&url, filename, &offered_from);
            let html = offer.page();
            self.download_offer = Some(offer);
            html
        } else if let Some(kind) = crash {
            Self::crash_page(&url, kind)
        } else {
            failure_page(&url, err)
        };
        self.show_built_in(&url, &html);
    }

    fn current_url_or_pending(&self) -> String {
        self.pending_url
            .clone()
            .unwrap_or_else(|| self.current_url().to_string())
    }

    /// Present browser-written `html` in place of the page at `url`.
    /// Not a visit, so not history.
    fn show_built_in(&mut self, url: &str, html: &str) {
        self.field_focused = false;
        self.sync_ime();
        self.loading_history = false;
        self.pending_history_index = None;
        self.pending_history_scroll = None;
        self.leave_remote_page();
        self.session_page_loads += 1;
        self.kind = PageKind::Fixture;
        self.remote_url = None;
        self.remote_title = None;
        self.pending_url = None;
        let shown = self
            .session
            .load_document(url, html)
            .map_err(|err| WindowError::Session(err.to_string()))
            .and_then(|()| self.refresh_frame());
        if let Err(err) = shown {
            log::error!("built-in page failed to render: {err}");
        }
        if self.mode != ChromeMode::UrlBar {
            self.ui.set_url_bar(url);
        }
        self.request_redraw();
    }

    /// Load the current address again (Cmd/Ctrl+R): a reload, or a
    /// retry when the page on screen says it failed.
    pub fn reload(&mut self) -> WindowResult<()> {
        if self.navigation_in_flight {
            return Ok(());
        }
        let url = self.current_url_or_pending().to_string();
        let initiator = if self.retry_failed_load {
            // Retry of the failed load: its own recorded
            // initiator, never the presented page's (round 2).
            self.pending_initiator.clone()
        } else {
            self.history_index
                .and_then(|index| self.history_stack.get(index))
                .and_then(|entry| entry.initiator.clone())
        };
        if self.history_index.is_some() && !self.retry_failed_load {
            self.loading_history = true;
            self.pending_history_index = self.history_index;
            self.pending_entry_url = Some(url.clone());
        }
        self.pending_history_scroll = None;
        self.navigate_to_initiated(&url, initiator)
    }

    /// Poll for a completed remote navigation (called from
    /// `about_to_wait`, redraws, and headless tests). Returns
    /// whether a new frame was presented.
    pub fn poll_renderer(&mut self) -> bool {
        self.poll_frames()
    }

    /// Drive one retained-loop pump step for the presented
    /// remote page (M3-71): ask the host worker to run due
    /// timers in the renderer under its deadline and repaint
    /// if anything changed. At most one pump is outstanding;
    /// a second call while one flies is a no-op. The repaint,
    /// when it lands, is adopted by [`Self::poll_renderer`].
    /// Exposed for the headless integration tests; the window
    /// loop drives it from `about_to_wait` while a remote
    /// page is presented.
    pub fn pump_retained_loop(&mut self) {
        if self.pump_outstanding
            || self.kind != PageKind::Remote
            || self.navigation_in_flight
            || self.failure_shown
        {
            return;
        }
        let Some(cmd) = &self.host_cmd else {
            return;
        };
        if cmd.send(HostCommand::Pump).is_ok() {
            self.pump_outstanding = true;
        }
    }

    fn record_history_for(&mut self, url: &str, title: &str) {
        let title = if title.is_empty() { url } else { title };
        self.history
            .record(url.to_string(), title.to_string(), unix_now());
        self.persist_history();
    }

    /// One synchronous find round-trip to the presented page's
    /// renderer, via the host worker (which owns the transport
    /// and its runtime). The exchange is local IPC over an
    /// already-parsed DOM, so blocking briefly on the reply is
    /// safe; navigations remain fully asynchronous.
    fn remote_find_roundtrip(
        &mut self,
        msg: IPCMessage,
        request_id: u64,
    ) -> Option<(usize, usize)> {
        if self.navigation_in_flight {
            return None;
        }
        let (reply_tx, reply_rx) = std::sync::mpsc::channel();
        self.host_cmd
            .as_ref()?
            .send(HostCommand::Find {
                msg,
                request_id,
                reply: reply_tx,
            })
            .ok()?;
        let status = reply_rx.recv_timeout(Duration::from_secs(6)).ok()??;
        self.remote_find_status = status;
        Some(status)
    }

    /// Run find for `query` over the presented page; returns
    /// `(current 1-based, total)`. Remote pages are searched by
    /// their renderer over IPC; trusted surfaces by the shell
    /// session.
    pub fn find_text(&mut self, query: &str) -> (usize, usize) {
        match self.kind {
            PageKind::Fixture => self.session.find_text(query).unwrap_or((0, 0)),
            PageKind::Remote => {
                self.remote_find_query = query.to_string();
                self.find_request_seq += 1;
                let request_id = self.find_request_seq;
                let msg = IPCMessage::BrowserToRenderer(BrowserToRenderer::FindText {
                    tab_id: SHELL_TAB_ID,
                    request_id,
                    query: query.to_string(),
                });
                self.remote_find_roundtrip(msg, request_id)
                    .unwrap_or(self.remote_find_status)
            }
        }
    }

    /// Advance find to the next match (wrapping) on the
    /// presented page.
    pub fn find_next(&mut self) -> (usize, usize) {
        match self.kind {
            PageKind::Fixture => {
                let _ = self.session.find_next();
                self.session.find_status()
            }
            PageKind::Remote => {
                self.find_request_seq += 1;
                let request_id = self.find_request_seq;
                let msg = IPCMessage::BrowserToRenderer(BrowserToRenderer::FindAdvance {
                    tab_id: SHELL_TAB_ID,
                    request_id,
                    step: 1,
                });
                self.remote_find_roundtrip(msg, request_id)
                    .unwrap_or(self.remote_find_status)
            }
        }
    }

    /// Step find back to the previous match (wrapping) on the
    /// presented page.
    pub fn find_previous(&mut self) -> (usize, usize) {
        match self.kind {
            PageKind::Fixture => {
                let _ = self.session.find_previous();
                self.session.find_status()
            }
            PageKind::Remote => {
                self.find_request_seq += 1;
                let request_id = self.find_request_seq;
                let msg = IPCMessage::BrowserToRenderer(BrowserToRenderer::FindAdvance {
                    tab_id: SHELL_TAB_ID,
                    request_id,
                    step: -1,
                });
                self.remote_find_roundtrip(msg, request_id)
                    .unwrap_or(self.remote_find_status)
            }
        }
    }

    /// Current find status `(current 1-based, total)` for the
    /// presented page.
    pub fn find_status(&self) -> (usize, usize) {
        match self.kind {
            PageKind::Fixture => self.session.find_status(),
            PageKind::Remote => self.remote_find_status,
        }
    }

    /// Clear find on the presented page.
    pub fn clear_find(&mut self) {
        match self.kind {
            PageKind::Fixture => self.session.clear_find(),
            PageKind::Remote => {
                self.remote_find_status = (0, 0);
                self.remote_find_query.clear();
                if let Some(cmd) = &self.host_cmd {
                    if cmd.send(HostCommand::FindClear).is_err() {
                        log::error!("remote find clear: host worker unavailable");
                    }
                }
            }
        }
    }

    fn refresh_frame(&mut self) -> WindowResult<()> {
        let dom = self
            .session
            .dom()
            .ok_or_else(|| WindowError::Session("no page loaded".to_string()))?;
        let current = self
            .session
            .current_url()
            .unwrap_or(self.fixture.url)
            .to_string();
        let document = spiral_core::Url::parse(&current).ok();
        let mut loader = crate::subresource::SubresourceLoader::default();
        let mut font_faces = Vec::new();
        let (stylesheet, images) = {
            let client = &self.trusted_client;
            let runtime = &self.trusted_runtime;
            runtime.block_on(async {
                let Some(document) = document.as_ref() else {
                    return (
                        collect_inline_page_stylesheet(dom, None, None),
                        RenderImages::default(),
                    );
                };
                let stylesheet = collect_page_stylesheet(
                    dom,
                    document,
                    client,
                    &mut loader,
                    None,
                    &mut font_faces,
                )
                .await;
                let images = load_page_images_from_dom(
                    client,
                    &mut loader,
                    dom,
                    document,
                    &stylesheet,
                    true,
                )
                .await;
                (stylesheet, images)
            })
        };
        let rendered = render_dom_frame_view(
            dom,
            &stylesheet,
            &images,
            &PageView {
                width: self.viewport.0,
                height: self.viewport.1,
                scroll_y: self.scroll_y,
                scale: self.scale_factor,
                fragment: None,
            },
        )
        .map_err(WindowError::from)?;
        self.frame = rendered.renderer;
        self.page_height = rendered.page_height;
        self.scroll_y = rendered.scroll_y;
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
        self.sync_ime();
    }

    /// Open find (Cmd/Ctrl+F) keeping any existing query.
    fn begin_find(&mut self) {
        self.mode = ChromeMode::Find;
        self.chrome_text = match self.kind {
            PageKind::Fixture => self.session.find_query().to_string(),
            PageKind::Remote => self.remote_find_query.clone(),
        };
        self.sync_ime();
    }

    /// Paste the system clipboard into the focused field or
    /// chrome editor (M3-55 goal 4).
    fn paste_text(&mut self) {
        let text = match arboard::Clipboard::new().and_then(|mut clipboard| clipboard.get_text()) {
            Ok(text) => text,
            Err(_) => return,
        };
        if text.is_empty() {
            return;
        }
        if self.field_focused && self.mode == ChromeMode::Normal {
            self.type_into_field(&text);
        } else if self.mode != ChromeMode::Normal {
            // Chrome editors are single-line (round 2):
            // pasted line breaks never enter them.
            let text: String = text.chars().filter(|c| *c != '\r' && *c != '\n').collect();
            self.chrome_text.push_str(&text);
            self.sync_chrome();
        }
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
                let _ = self.find_text(&query);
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
            let _ = self.find_next();
        } else {
            let _ = self.find_previous();
        }
        let (current, total) = self.find_status();
        log::info!("find: {current} of {total}");
    }

    /// Esc in an editor: abandon editing (find results clear;
    /// the URL bar restores the current URL).
    fn cancel_chrome(&mut self) {
        match self.mode {
            ChromeMode::Find => self.clear_find(),
            ChromeMode::UrlBar => {
                let url = self.current_url().to_string();
                self.ui.set_url_bar(&url);
            }
            ChromeMode::Normal => {}
        }
        self.mode = ChromeMode::Normal;
        self.chrome_text.clear();
        self.sync_ime();
    }

    /// Download the current page URL (Cmd/Ctrl+D) into the
    /// downloads directory under the URL's suggested filename
    /// (a taken name gets a numbered suffix; never overwrites).
    /// On a page offering a file, save that file under the name
    /// shown and say how it went.
    ///
    /// This synchronous form waits for the worker's result and is
    /// kept for callers that want the saved record; the window's
    /// own Cmd/Ctrl+D handler uses [`Self::start_download_current`]
    /// so the event loop never blocks (M3-63).
    pub fn download_current(&mut self) -> WindowResult<DownloadRecord> {
        if self.active_download.is_some() {
            return Err(WindowError::Download(
                "a download is already in progress".to_string(),
            ));
        }
        let prepared = self.prepare_download()?;
        let id = self.start_prepared_download(prepared)?;
        loop {
            self.poll_downloads();
            if let Some((done_id, result)) = self.finished_download.take() {
                if done_id == id {
                    return result.map_err(|err| WindowError::Download(err.to_string()));
                }
                self.finished_download = Some((done_id, result));
            }
            match self.download_rx.recv_timeout(Duration::from_millis(50)) {
                Ok(event) => {
                    self.apply_download_event(event);
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(WindowError::Download("download worker stopped".to_string()));
                }
            }
        }
    }

    /// Start downloading the current page URL without waiting for it
    /// (M3-63): the transfer runs in the download worker and the
    /// window keeps navigating, scrolling and redrawing. Progress and
    /// the result show in the status strip (and a result page for an
    /// offered file); [`Self::cancel_download`] stops it.
    pub fn start_download_current(&mut self) -> WindowResult<()> {
        if self.active_download.is_some() {
            return Err(WindowError::Download(
                "a download is already in progress".to_string(),
            ));
        }
        let prepared = self.prepare_download()?;
        self.start_prepared_download(prepared)?;
        Ok(())
    }

    fn prepare_download(&self) -> WindowResult<PreparedDownload> {
        // The shell-tracked URL (fixture session or renderer
        // report), never a browser-process parse of the page.
        let url = self.current_url().to_string();
        if url.is_empty() {
            return Err(WindowError::Download(
                "no page loaded to download".to_string(),
            ));
        }
        if url.starts_with("spiral-fixture://") {
            return Err(WindowError::Download(format!(
                "fixture page {url} cannot be downloaded"
            )));
        }
        let dir = self.downloads_dir.as_ref().ok_or_else(|| {
            WindowError::Download(
                "no downloads directory: pass --downloads-dir or set HOME".to_string(),
            )
        })?;
        let offer = self.download_offer.clone();
        let filename = match &offer {
            Some(offer) => offer.filename.clone(),
            None => suggested_filename(&url),
        };
        let dest = dir.join(&filename);
        // Judge the re-fetch under the offering page's
        // context when this download came from an offer;
        // a plain page download is its own document.
        let page_url = match &offer {
            Some(offer) if !offer.offered_from.is_empty() => offer.offered_from.clone(),
            _ => url.clone(),
        };
        Ok(PreparedDownload {
            url,
            dest,
            page_url,
            offer,
            filename,
        })
    }

    fn start_prepared_download(&mut self, prepared: PreparedDownload) -> WindowResult<u64> {
        let id = self.download_seq + 1;
        let cancel = DownloadCancel::new();
        let Some(command) = &self.download_cmd else {
            return Err(WindowError::Download(
                "download worker unavailable".to_string(),
            ));
        };
        command
            .send(DownloadCommand {
                id,
                url: prepared.url.clone(),
                dest: prepared.dest,
                page_url: prepared.page_url,
                cancel: cancel.clone(),
            })
            .map_err(|_| WindowError::Download("download worker unavailable".to_string()))?;
        self.download_seq = id;
        self.finished_download = None;
        self.active_download = Some(ActiveDownload {
            id,
            url: prepared.url,
            filename: prepared.filename,
            offer: prepared.offer,
            progress: DownloadProgress {
                bytes: 0,
                total: None,
            },
            cancel,
        });
        self.refresh_download_status();
        self.request_redraw();
        Ok(id)
    }

    /// The transfer in flight, if any.
    #[must_use]
    pub fn active_download(&self) -> Option<DownloadActivity> {
        self.active_download
            .as_ref()
            .map(|active| DownloadActivity {
                url: active.url.clone(),
                filename: active.filename.clone(),
                progress: active.progress,
            })
    }

    /// The outcome of the most recent download, kept until the next
    /// navigation or download.
    #[must_use]
    pub fn last_download(&self) -> Option<&DownloadNotice> {
        self.last_download.as_ref()
    }

    /// Cancel the transfer in flight; returns whether one was still
    /// running. The worker removes its `.part` file, and a later
    /// [`Self::poll_downloads`] clears the activity and records the
    /// cancelled outcome.
    pub fn cancel_download(&mut self) -> bool {
        let Some(active) = self.active_download.as_ref() else {
            return false;
        };
        if active.cancel.is_cancelled() {
            return false;
        }
        active.cancel.cancel();
        self.refresh_download_status();
        self.request_redraw();
        true
    }

    /// Stop any download in flight and wait for the worker to clean up
    /// its `.part` file before the window closes (M3-63).
    fn stop_downloads_for_close(&mut self) {
        if let Some(active) = &self.active_download {
            active.cancel.cancel();
            self.refresh_download_status();
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        while self.active_download.is_some() && Instant::now() < deadline {
            self.poll_downloads();
            if self.active_download.is_none() {
                break;
            }
            match self.download_rx.recv_timeout(Duration::from_millis(20)) {
                Ok(event) => {
                    self.apply_download_event(event);
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        if self.active_download.is_some() {
            log::warn!("download still stopping at window close; drop will finish cleanup");
        }
    }

    /// Collect progress and outcomes posted by the download worker.
    /// Returns whether anything changed; called from the window loop
    /// and by headless tests.
    pub fn poll_downloads(&mut self) -> bool {
        let mut changed = false;
        while let Ok(event) = self.download_rx.try_recv() {
            if self.apply_download_event(event) {
                changed = true;
            }
        }
        if changed {
            self.request_redraw();
        }
        changed
    }

    fn refresh_download_status(&mut self) {
        self.download_status = if let Some(active) = &self.active_download {
            Some(if active.cancel.is_cancelled() {
                format!("Cancelling {}...", active.filename)
            } else if let Some(total) = active.progress.total {
                format!(
                    "Downloading {}: {} of {} bytes",
                    active.filename, active.progress.bytes, total
                )
            } else {
                format!(
                    "Downloading {}: {} bytes",
                    active.filename, active.progress.bytes
                )
            })
        } else {
            self.last_download.as_ref().map(download_notice_text)
        };
    }

    fn apply_download_event(&mut self, event: DownloadEvent) -> bool {
        match event {
            DownloadEvent::Progress { id, progress } => {
                let Some(active) = self.active_download.as_mut() else {
                    return false;
                };
                if active.id != id || active.progress == progress {
                    return false;
                }
                active.progress = progress;
                self.refresh_download_status();
                true
            }
            DownloadEvent::Finished { id, result } => {
                let Some(active) = self.active_download.take() else {
                    return false;
                };
                if active.id != id {
                    self.active_download = Some(active);
                    return false;
                }
                let (state, dest, bytes) = match &result {
                    Ok(record) => (
                        record.state.clone(),
                        Some(record.dest.clone()),
                        record.bytes,
                    ),
                    Err(DownloadError::Cancelled) => (DownloadState::Cancelled, None, 0),
                    Err(err) => (DownloadState::Failed(err.to_string()), None, 0),
                };
                self.last_download = Some(DownloadNotice {
                    url: active.url.clone(),
                    filename: active.filename.clone(),
                    dest,
                    bytes,
                    state,
                });
                if let Some(offer) = active.offer {
                    // Backgrounding lets the user leave the offer page
                    // (or open a newer offer) while the file arrives, so
                    // only present the result page when this offer is
                    // still the one on screen and nothing else is
                    // navigating (M3-63 fix round).
                    let still_presenting_offer = !self.navigation_in_flight
                        && self.download_offer.as_ref() == Some(&offer)
                        && self.current_url() == active.url;
                    if still_presenting_offer {
                        let html = match &result {
                            Ok(record) => {
                                self.download_offer = None;
                                offer.saved_page(&record.dest)
                            }
                            Err(DownloadError::Cancelled) => offer.cancelled_page(),
                            Err(err) => offer.failed_page(err),
                        };
                        self.show_built_in(&active.url, &html);
                    }
                }
                self.refresh_download_status();
                self.finished_download = Some((id, result));
                true
            }
        }
    }

    /// Bring the prompt on screen in line with the oldest waiting
    /// permission question. Only remote pages ask, so nothing shows
    /// over a trusted page; the next navigation withdraws it.
    fn sync_prompt(&mut self, now: Instant) {
        let current = self
            .permissions
            .current_prompt()
            .filter(|_| self.kind == PageKind::Remote);
        if current.as_ref() == self.shown_prompt.as_ref().map(|shown| &shown.prompt) {
            return;
        }
        self.shown_prompt = current.and_then(|prompt| match render_prompt(&prompt) {
            Ok(frame) => Some(ShownPrompt {
                prompt,
                since: now,
                frame,
            }),
            Err(err) => {
                log::error!("permission prompt failed to render: {err}");
                self.permissions.answer(&prompt, PromptAnswer::Dismiss);
                None
            }
        });
    }

    /// Answer the prompt on screen if `code` is one of its keys.
    /// Returns whether the key was the prompt's (too early counts:
    /// Esc must not close the window instead). A held key never
    /// answers, nor carries on to close the window once the press
    /// that began it has.
    fn prompt_key(&mut self, code: KeyCode, repeat: bool, now: Instant) -> bool {
        let answer = match code {
            KeyCode::KeyY => PromptAnswer::Allow,
            KeyCode::KeyN => PromptAnswer::Block,
            KeyCode::Escape => PromptAnswer::Dismiss,
            _ => return false,
        };
        if repeat {
            return true;
        }
        let Some(shown) = &self.shown_prompt else {
            return false;
        };
        if now.duration_since(shown.since) >= PROMPT_ARM_DELAY {
            self.permissions.answer(&shown.prompt, answer);
        }
        true
    }

    /// Present the open permissions view for `rows` at `selected`
    /// (M3-36); a render failure closes the view rather than
    /// showing a broken one.
    fn show_permissions_rows(&mut self, rows: Vec<SavedPermission>, selected: usize) {
        match render_permissions_view(&rows, selected) {
            Ok(frame) => {
                self.shown_permissions = Some(ShownPermissions {
                    selected,
                    rows,
                    frame,
                });
            }
            Err(err) => {
                log::error!("permissions view failed to render: {err}");
                self.shown_permissions = None;
            }
        }
    }

    /// Open the saved-permissions view (Cmd/Ctrl+P, M3-36): the
    /// shell lists every saved answer and can flip or reset each.
    fn begin_permissions_view(&mut self) {
        let rows = self.permissions.saved_permissions();
        self.show_permissions_rows(rows, 0);
        self.request_redraw();
    }

    /// Re-read the saved answers while the view is open (M3-36):
    /// a flip, reset or outside change re-renders the list,
    /// keeping the selection on the same row where it still exists.
    fn sync_permissions_view(&mut self) {
        let Some(shown) = self.shown_permissions.as_ref() else {
            return;
        };
        let rows = self.permissions.saved_permissions();
        if rows == shown.rows {
            return;
        }
        let selected = shown.selected.min(rows.len().saturating_sub(1));
        self.show_permissions_rows(rows, selected);
    }

    /// The saved-permissions view owns the keyboard while it is
    /// open (M3-36): arrows move the selection, Space/Enter flips
    /// the selected answer, Backspace/Delete resets it (the next
    /// connect asks again), Escape closes the view. A held key
    /// never acts. Returns whether the view is open and so
    /// consumed the key.
    fn permissions_view_key(&mut self, code: KeyCode, repeat: bool) -> bool {
        let Some(shown) = self.shown_permissions.as_ref() else {
            return false;
        };
        let (selected, rows) = (shown.selected, shown.rows.clone());
        if repeat {
            return true;
        }
        match code {
            KeyCode::Escape => self.shown_permissions = None,
            KeyCode::ArrowUp | KeyCode::ArrowDown => {
                let selected = if code == KeyCode::ArrowUp {
                    selected.saturating_sub(1)
                } else {
                    (selected + 1).min(rows.len().saturating_sub(1))
                };
                self.show_permissions_rows(rows, selected);
            }
            KeyCode::Space | KeyCode::Enter | KeyCode::NumpadEnter => {
                if let Some(row) = rows.get(selected) {
                    self.permissions.set_saved_permission(
                        &row.origin,
                        row.permission,
                        Some(!row.allowed),
                    );
                }
                self.sync_permissions_view();
            }
            KeyCode::Backspace | KeyCode::Delete => {
                if let Some(row) = rows.get(selected) {
                    self.permissions
                        .set_saved_permission(&row.origin, row.permission, None);
                }
                self.sync_permissions_view();
            }
            _ => {}
        }
        true
    }

    /// Bring the agent approval prompt on screen in line with the
    /// oldest pending Ask (M3-61). A request whose exact
    /// parameters cannot be shown in full is refused fail-closed
    /// instead of presented shortened.
    fn sync_approval_prompt(&mut self, now: Instant) -> bool {
        let bridge = self.mcp_bridge();
        let pending = bridge.as_ref().and_then(|bridge| bridge.pending_approval());
        let same = pending.as_ref().map(|approval| &approval.reference)
            == self
                .shown_approval
                .as_ref()
                .map(|shown| &shown.approval.reference);
        if same {
            return false;
        }
        let mut changed = self.shown_approval.take().is_some();
        if let Some(approval) = pending {
            match render_approval_prompt(&approval) {
                Ok(frame) => {
                    self.shown_approval = Some(ShownApproval {
                        approval,
                        since: now,
                        frame,
                    });
                    changed = true;
                }
                Err(reason) => {
                    log::error!("agent approval request refused: {reason}");
                    if let Some(bridge) = bridge {
                        bridge.operator_refuse(&approval.reference);
                    }
                    self.status_line = "Agent action refused: too large to show".to_string();
                    changed = true;
                }
            }
        }
        changed
    }

    /// Answer the approval prompt on screen if `code` is one of
    /// its keys (M3-61). Same rules as the permission prompt: an
    /// early key is swallowed, a held key never answers, and a
    /// held key that began on the prompt never leaks on to close
    /// the window. Only the browser process calls this; the agent
    /// client has no path to it.
    fn approval_key(&mut self, code: KeyCode, repeat: bool, now: Instant) -> bool {
        let allow = match code {
            KeyCode::KeyY => true,
            KeyCode::KeyN | KeyCode::Escape => false,
            _ => return false,
        };
        if repeat {
            return true;
        }
        let Some(shown) = &self.shown_approval else {
            return false;
        };
        if now.duration_since(shown.since) < PROMPT_ARM_DELAY {
            return true;
        }
        let reference = shown.approval.reference.clone();
        if let Some(bridge) = self.mcp_bridge() {
            if allow {
                bridge.operator_grant(&reference);
            } else {
                bridge.operator_refuse(&reference);
            }
        }
        self.shown_approval = None;
        self.request_redraw();
        true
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
    fn on_key_press(&mut self, event_loop: &ActiveEventLoop, key_event: &winit::event::KeyEvent) {
        let PhysicalKey::Code(code) = &key_event.physical_key else {
            return;
        };
        let repeat = key_event.repeat;
        let command = self.modifiers.super_key() || self.modifiers.control_key();
        let shift = self.modifiers.shift_key();
        // The saved-permissions view is modal while open (M3-36).
        if self.permissions_view_key(*code, repeat) {
            return;
        }
        if self.mode == ChromeMode::Normal && !command {
            let now = Instant::now();
            if self.approval_key(*code, repeat, now) || self.prompt_key(*code, repeat, now) {
                return;
            }
        }
        match code {
            KeyCode::KeyL if command => self.begin_url_bar(),
            KeyCode::KeyF if command => self.begin_find(),
            KeyCode::KeyR if command => {
                if !repeat {
                    if let Err(err) = self.reload() {
                        log::error!("reload failed: {err}");
                    }
                    self.request_redraw();
                }
            }
            KeyCode::KeyV if command => {
                self.paste_text();
                self.request_redraw();
            }
            KeyCode::KeyD if command && !repeat => {
                let url = self.current_url().to_string();
                match self.start_download_current() {
                    Ok(()) => log::info!("download started for {url}"),
                    Err(err) => log::error!("download failed: {err}"),
                }
                self.request_redraw();
            }
            KeyCode::KeyP if command => self.begin_permissions_view(),
            KeyCode::Escape => {
                if self.handle_escape_key() {
                    event_loop.exit();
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
                ChromeMode::Normal => {
                    if self.field_focused {
                        self.press_field_key(spiral_core::FieldKey::Enter);
                        self.request_redraw();
                    }
                }
            },
            KeyCode::ArrowLeft if self.modifiers.alt_key() => {
                self.go_back();
                self.request_redraw();
            }
            KeyCode::ArrowRight if self.modifiers.alt_key() => {
                self.go_forward();
                self.request_redraw();
            }
            KeyCode::BrowserBack => {
                self.go_back();
                self.request_redraw();
            }
            KeyCode::BrowserForward => {
                self.go_forward();
                self.request_redraw();
            }
            KeyCode::F5 if !command => {
                if let Err(err) = self.reload() {
                    log::error!("reload failed: {err}");
                }
                self.request_redraw();
            }
            // Tab moves focus into/through page fields
            // (M3-55); from a chrome editor it first closes
            // the editor (restoring the URL bar text).
            KeyCode::Tab => {
                if self.mode != ChromeMode::Normal {
                    self.cancel_chrome();
                }
                self.press_field_key(spiral_core::FieldKey::Tab { reverse: shift });
                self.request_redraw();
            }
            // Field keys while a control holds focus (M3-55):
            // these precede the page-scrolling arms below.
            KeyCode::Space if self.field_focused && self.mode == ChromeMode::Normal && !command => {
                self.press_field_key(spiral_core::FieldKey::Space);
                self.request_redraw();
            }
            KeyCode::Backspace
                if self.field_focused && self.mode == ChromeMode::Normal && !command =>
            {
                self.press_field_key(spiral_core::FieldKey::Backspace);
                self.request_redraw();
            }
            KeyCode::Delete
                if self.field_focused && self.mode == ChromeMode::Normal && !command =>
            {
                self.press_field_key(spiral_core::FieldKey::Delete);
                self.request_redraw();
            }
            KeyCode::Home if self.field_focused && self.mode == ChromeMode::Normal && !command => {
                self.press_field_key(spiral_core::FieldKey::Home);
                self.request_redraw();
            }
            KeyCode::End if self.field_focused && self.mode == ChromeMode::Normal && !command => {
                self.press_field_key(spiral_core::FieldKey::End);
                self.request_redraw();
            }
            KeyCode::ArrowLeft
                if self.field_focused && self.mode == ChromeMode::Normal && !command =>
            {
                self.press_field_key(spiral_core::FieldKey::ArrowLeft);
                self.request_redraw();
            }
            KeyCode::ArrowRight
                if self.field_focused && self.mode == ChromeMode::Normal && !command =>
            {
                self.press_field_key(spiral_core::FieldKey::ArrowRight);
                self.request_redraw();
            }
            KeyCode::ArrowUp
                if self.field_focused && self.mode == ChromeMode::Normal && !command =>
            {
                self.press_field_key(spiral_core::FieldKey::ArrowUp);
                self.request_redraw();
            }
            KeyCode::ArrowDown
                if self.field_focused && self.mode == ChromeMode::Normal && !command =>
            {
                self.press_field_key(spiral_core::FieldKey::ArrowDown);
                self.request_redraw();
            }
            // Page scrolling keys (M3-53): Normal mode only,
            // so typing in the URL/find bars keeps its keys.
            KeyCode::PageDown if self.mode == ChromeMode::Normal && !command => {
                self.page_down();
                self.request_redraw();
            }
            KeyCode::Space if self.mode == ChromeMode::Normal && !command => {
                if shift {
                    self.page_up();
                } else {
                    self.page_down();
                }
                self.request_redraw();
            }
            KeyCode::PageUp if self.mode == ChromeMode::Normal && !command => {
                self.page_up();
                self.request_redraw();
            }
            KeyCode::Home if self.mode == ChromeMode::Normal && !command => {
                self.scroll_to(0.0);
                self.request_redraw();
            }
            KeyCode::End if self.mode == ChromeMode::Normal && !command => {
                self.scroll_to(f32::MAX);
                self.request_redraw();
            }
            KeyCode::ArrowDown if self.mode == ChromeMode::Normal && !command => {
                self.scroll_by(LINE_SCROLL);
                self.request_redraw();
            }
            KeyCode::ArrowUp if self.mode == ChromeMode::Normal && !command => {
                self.scroll_by(-LINE_SCROLL);
                self.request_redraw();
            }
            KeyCode::Backspace if self.mode != ChromeMode::Normal => self.backspace(),
            _ => {
                // Logical character input (M3-55 goal 4):
                // the layout/IME-aware character winit
                // reports for this press, falling back to
                // the physical US mapping when there is
                // none. Command chords never type. Routes to
                // the focused page field, else the chrome
                // editor in UrlBar/Find modes. Ctrl+Alt with
                // a character is AltGr on layouts winit does
                // not filter (round 3 note): typing the
                // third-level character is intended there.
                let altgr_typing = self.modifiers.control_key()
                    && self.modifiers.alt_key()
                    && !self.modifiers.super_key();
                if !command || altgr_typing {
                    let logical = match &key_event.logical_key {
                        Key::Character(text) => Some(text.as_str()),
                        _ => None,
                    };
                    // Dead keys compose via the following IME
                    // commit; the physical fallback must not
                    // insert a literal early (round 2).
                    let dead = matches!(key_event.logical_key, Key::Dead(_));
                    if self.field_focused && self.mode == ChromeMode::Normal {
                        match logical {
                            Some(text) => self.type_into_field(text),
                            None if !dead => {
                                if let Some(ch) = char_for_code(*code, shift) {
                                    self.type_into_field(&ch.to_string());
                                }
                            }
                            None => {}
                        }
                    } else if self.mode != ChromeMode::Normal {
                        match logical {
                            Some(text) => {
                                for ch in text.chars() {
                                    self.type_char(ch);
                                }
                            }
                            None if !dead => {
                                if let Some(ch) = char_for_code(*code, shift) {
                                    self.type_char(ch);
                                }
                            }
                            None => {}
                        }
                    }
                }
            }
        }
    }

    fn draw(&mut self) {
        let now = Instant::now();
        self.sync_prompt(now);
        let _ = self.sync_approval_prompt(now);
        self.sync_permissions_view();
        let strip_pixels = if self.shows_status_strip() {
            self.status_strip_pixels()
        } else {
            None
        };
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
            // Native-size blit when the frame matches the
            // surface; scaled otherwise (a frame shrunk by
            // the byte cap, or a window resized before its
            // repaint lands) so the page always fills it.
            if frame_w == w && frame_h == h {
                blit_frame(&pixels, frame_w, frame_h, &mut buffer, w, h, background);
            } else if self.kind == PageKind::Remote {
                blit_frame_scaled(&pixels, frame_w, frame_h, &mut buffer, w, h, background);
            } else {
                // Trusted/failure pages render at the
                // default viewport; keep their aspect by
                // anchoring native-size (round 2 note).
                blit_frame(&pixels, frame_w, frame_h, &mut buffer, w, h, background);
            }
            if let Some(shown) = &self.shown_approval {
                let strip = h.min(shown.frame.height());
                let frame = &shown.frame;
                blit_frame(
                    frame.pixels(),
                    frame.width(),
                    frame.height(),
                    &mut buffer[..(w * strip) as usize],
                    w,
                    strip,
                    pack_pixel([255, 255, 255, 255]),
                );
            } else if let Some(shown) = &self.shown_prompt {
                // Over the page, full width, so no page content can
                // sit beside it and pass for part of it.
                let strip = h.min(PROMPT_HEIGHT);
                let frame = &shown.frame;
                blit_frame(
                    frame.pixels(),
                    frame.width(),
                    frame.height(),
                    &mut buffer[..(w * strip) as usize],
                    w,
                    strip,
                    pack_pixel([255, 255, 255, 255]),
                );
            }
            if let Some(shown) = &self.shown_permissions {
                // Modal over the page, full width, drawn last so it
                // covers any prompt beneath it (M3-36).
                let strip = h.min(shown.frame.height());
                let frame = &shown.frame;
                blit_frame(
                    frame.pixels(),
                    frame.width(),
                    frame.height(),
                    &mut buffer[..(w * strip) as usize],
                    w,
                    strip,
                    pack_pixel([255, 255, 255, 255]),
                );
            }
            if let Some((strip, strip_w, strip_src_h)) = strip_pixels {
                let out_h = ((STATUS_HEIGHT * self.scale_factor).round() as u32)
                    .min(h)
                    .max(1);
                if h > out_h {
                    let y0 = h - out_h;
                    blit_frame_scaled(
                        &strip,
                        strip_w,
                        strip_src_h,
                        &mut buffer[(y0 * w) as usize..],
                        w,
                        out_h,
                        pack_pixel([238, 238, 238, 255]),
                    );
                }
            }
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
        // Seed viewport/scale from the real window so the
        // first navigation already paints at display size
        // (M3-53 round 2), instead of depending on winit
        // sending Resized/ScaleFactorChanged at creation.
        let scale = window.scale_factor() as f32;
        let size = window.inner_size();
        self.resize_to(size.width as f32 / scale, size.height as f32 / scale, scale);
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

    /// The waiting permission questions changed.
    fn user_event(&mut self, _event_loop: &ActiveEventLoop, (): ()) {
        self.request_redraw();
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if self.service_mcp(Instant::now()) {
            self.request_redraw();
        }
        if self.poll_downloads() {
            self.request_redraw();
        }
        if self.poll_frames() {
            self.request_redraw();
        }
        // Retained-loop pumps (M3-71): while a remote page is
        // presented, ask the renderer for one due-timer step
        // whenever nothing else is outstanding — the browser's
        // frame cadence decides when timers fire, never the
        // renderer's own clocks.
        self.pump_retained_loop();
        // Nothing wakes the loop when the host worker posts a
        // frame, so poll on a short wait-until deadline while a
        // navigation, view repaint, hover, or pump is in flight
        // — and while a remote page is presented, so its next
        // pump issues promptly — and block indefinitely
        // otherwise (no busy-wait at idle).
        let pumping = self.pump_outstanding
            || (self.kind == PageKind::Remote && !self.navigation_in_flight && !self.failure_shown);
        if self.navigation_in_flight
            || self.view_outstanding > 0
            || self.hover_outstanding
            || pumping
            || self.active_download.is_some()
            || self.mcp_server.is_some()
        {
            event_loop.set_control_flow(ControlFlow::WaitUntil(
                Instant::now() + Duration::from_millis(50),
            ));
        } else {
            event_loop.set_control_flow(ControlFlow::Wait);
        }
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        _window_id: WindowId,
        event: WindowEvent,
    ) {
        match event {
            WindowEvent::CloseRequested => {
                // A running download is cancelled and its `.part`
                // file cleaned up before the window closes (M3-63).
                self.stop_downloads_for_close();
                event_loop.exit();
            }
            WindowEvent::ModifiersChanged(modifiers) => {
                self.modifiers = modifiers.state();
            }
            WindowEvent::KeyboardInput { event: key, .. } if key.state == ElementState::Pressed => {
                self.on_key_press(event_loop, &key);
            }
            WindowEvent::Ime(ime) => {
                // Committed IME text lands like typed text
                // (M3-55 goal 4). Composition previews
                // (Preedit) are not painted in this subset:
                // the committed string still lands whole.
                if let winit::event::Ime::Commit(text) = ime {
                    if self.field_focused && self.mode == ChromeMode::Normal {
                        self.type_into_field(&text);
                    } else if self.mode != ChromeMode::Normal {
                        self.chrome_text.push_str(&text);
                        self.sync_chrome();
                    }
                }
                self.request_redraw();
            }
            WindowEvent::MouseWheel { delta, .. } => {
                match delta {
                    winit::event::MouseScrollDelta::LineDelta(_, y) => {
                        self.scroll_by(-(y * LINE_SCROLL));
                    }
                    winit::event::MouseScrollDelta::PixelDelta(p) => {
                        // Physical to logical; the OS supplies
                        // momentum as further events (no synthetic
                        // flicks, M3-54 round 2).
                        self.scroll_by(-(p.y as f32) / self.scale_factor.max(0.01));
                    }
                }
                self.request_redraw();
            }
            WindowEvent::CursorMoved { position, .. } => {
                let scale = self.scale_factor.max(0.01);
                self.hover_at(position.x as f32 / scale, position.y as f32 / scale);
                self.request_redraw();
            }
            WindowEvent::CursorLeft { .. } => {
                self.status_line.clear();
                self.pending_hover = None;
                self.hover_reply_point = None;
                self.update_cursor();
                self.request_redraw();
            }
            WindowEvent::MouseInput {
                button: winit::event::MouseButton::Left,
                state: ElementState::Pressed,
                ..
            } => {
                let (x, y) = self.cursor_pos;
                self.click_at(x, y);
                self.request_redraw();
            }
            WindowEvent::Resized(size) => {
                let scale = self
                    .surface_state
                    .as_ref()
                    .map_or(1.0, |state| state.window.scale_factor() as f32);
                self.resize_to(size.width as f32 / scale, size.height as f32 / scale, scale);
                let _ = self.poll_frames();
                self.draw();
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                let scale = scale_factor as f32;
                let size = self
                    .surface_state
                    .as_ref()
                    .map_or(winit::dpi::PhysicalSize::default(), |state| {
                        state.window.inner_size()
                    });
                self.resize_to(size.width as f32 / scale, size.height as f32 / scale, scale);
                let _ = self.poll_frames();
                self.draw();
            }
            WindowEvent::RedrawRequested => {
                let _ = self.poll_downloads();
                let _ = self.poll_frames();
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
    let proxy = event_loop.create_proxy();
    app.permissions.set_notify(move || {
        // Fails only once the loop has ended.
        let _ = proxy.send_event(());
    });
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
    fn frame_to_renderer_validates_untrusted_payloads() {
        let rgba = [255, 0, 0, 255, 0, 255, 0, 255];
        let frame = frame_to_renderer(2, 1, &rgba).expect("exact payload");
        assert_eq!(frame.pixels(), [[255, 0, 0, 255], [0, 255, 0, 255]]);
        // Truncated, padded, zero-dimension and oversized
        // payloads from an untrusted renderer are all refused.
        assert!(frame_to_renderer(2, 1, &rgba[..7]).is_err());
        let mut padded = rgba.to_vec();
        padded.push(0);
        assert!(frame_to_renderer(2, 1, &padded).is_err());
        assert!(frame_to_renderer(0, 1, &[]).is_err());
        assert!(frame_to_renderer(5000, 1, &[0u8; 4]).is_err());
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
    fn blit_frame_scaled_fills_the_surface() {
        // A 2x1 frame scaled into 4x2 fills every pixel
        // (M3-53 round 1: cap-shrunk frames cover large
        // windows instead of leaving background strips).
        let frame: Vec<Rgba> = vec![[255, 0, 0, 255], [0, 0, 255, 255]];
        let mut out = vec![0u32; 8];
        blit_frame_scaled(&frame, 2, 1, &mut out, 4, 2, 0);
        let red = pack_pixel([255, 0, 0, 255]);
        let blue = pack_pixel([0, 0, 255, 255]);
        assert_eq!(out, vec![red, red, blue, blue, red, red, blue, blue]);
        // Degenerate geometry fills background, never panics.
        let mut tiny = vec![7u32; 4];
        blit_frame_scaled(&frame, 0, 0, &mut tiny, 2, 2, 9);
        assert_eq!(tiny, vec![9, 9, 9, 9]);
    }

    #[test]
    fn click_initiator_only_from_the_presented_site() {
        let target = spiral_core::Url::parse("https://bank.example/out").expect("target");
        // Presented page on the target site + established
        // chain: the target URL is the initiator.
        assert_eq!(
            click_initiator(
                Some(target.clone()),
                Some("https://bank.example/final"),
                true,
            ),
            "https://bank.example/out"
        );
        // Presented page elsewhere (redirect): fail closed.
        assert_eq!(
            click_initiator(
                Some(target.clone()),
                Some("https://evil.example/page"),
                true
            ),
            CROSS_SITE_INITIATOR
        );
        // Chain left the target site: fail closed even when
        // the presented URL claims the target site.
        assert_eq!(
            click_initiator(
                Some(target.clone()),
                Some("https://bank.example/final"),
                false
            ),
            CROSS_SITE_INITIATOR
        );
        // No presented record / no target: fail closed.
        assert_eq!(
            click_initiator(Some(target), None, true),
            CROSS_SITE_INITIATOR
        );
        assert_eq!(
            click_initiator(None, Some("https://bank.example/"), true),
            CROSS_SITE_INITIATOR
        );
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
    /// silently. The committed PNGs were last regenerated at
    /// M3-41, when the HTML default styles (heading sizes,
    /// body and paragraph margins) landed; before that at
    /// M3-57, when page text moved to bundled outline fonts
    /// (ADR 0047); before that at M3-40, which stacked blocks
    /// in `body`. A deliberate rendering change must
    /// regenerate them deliberately.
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
    fn trusted_refresh_applies_page_styles_and_loads_images() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let png = std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../spiral-imagedecoder/tests/fixtures/red.png"
        ))
        .expect("red fixture");
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let html = format!(
            "<html><head><style>body {{ background-color: #0000ff; }}</style></head>\
             <body><img src=\"http://127.0.0.1:{port}/red.png\"></body></html>"
        );
        let served_html = html.clone();
        std::thread::spawn(move || {
            for _ in 0..2 {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                let mut received = Vec::new();
                let mut buf = [0u8; 4096];
                while !received.windows(4).any(|w| w == b"\r\n\r\n") {
                    match stream.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => received.extend_from_slice(&buf[..n]),
                    }
                }
                let request = String::from_utf8_lossy(&received);
                let path = request.split_whitespace().nth(1).unwrap_or("/");
                let (headers, body): (&str, &[u8]) = if path == "/red.png" {
                    ("content-type: image/png\r\n", &png)
                } else {
                    ("content-type: text/html\r\n", served_html.as_bytes())
                };
                let head = format!(
                    "HTTP/1.1 200 OK\r\n{headers}content-length: {}\r\nconnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(body);
            }
        });

        let mut app = ShellApp::new(
            WindowConfig {
                ephemeral: true,
                ..WindowConfig::default()
            },
            fixture_by_name("alpha").expect("alpha"),
        )
        .expect("shell app");
        app.session
            .load_document(&format!("http://127.0.0.1:{port}/page"), &html)
            .expect("load trusted page");
        app.kind = PageKind::Fixture;
        app.scroll_y = 0.0;
        app.refresh_frame().expect("refresh trusted frame");
        let pixels = app.frame().pixels().to_vec();
        assert!(
            pixels.iter().any(|p| p[0] == 0 && p[1] == 0 && p[2] == 255),
            "trusted refresh applies the page's style block"
        );
        assert!(
            pixels.iter().any(|p| p[0] == 255 && p[1] == 0 && p[2] == 0),
            "trusted refresh loads and draws the page image"
        );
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
    fn storage_snapshot_lives_outside_the_renderer_profile_directory() {
        let dir =
            std::env::temp_dir().join(format!("spiral-m310-storage-root-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let config = WindowConfig {
            history_dir: Some(dir.clone()),
            ..WindowConfig::default()
        };
        let app = ShellApp::new(config, fixture_by_name("alpha").expect("alpha")).expect("open");
        drop(app);
        assert!(
            dir.join("storage.postcard").is_file(),
            "storage snapshot must persist under the browser-only profile root"
        );
        assert!(
            !dir.join("renderer").join("storage.postcard").exists(),
            "storage snapshot must never live in the renderer-readable/writable directory"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn opening_a_trusted_page_drops_the_question() {
        use crate::local_network::{Access, Initiator};
        let page = Initiator::new("https://app.example:443");
        page.record_navigation("app.example", 443, "8.8.8.8".parse().unwrap());
        let router = ["192.168.1.1".parse().unwrap()];
        for url in ["about:blank", "spiral-fixture://beta/"] {
            let config = WindowConfig::default();
            let mut app =
                ShellApp::new(config, fixture_by_name("alpha").expect("alpha")).expect("open");
            assert_eq!(
                app.permissions.check(&page, SHELL_TAB_ID, &router),
                Access::Pending
            );
            app.navigate_to(url).expect("navigate");
            // The host answers in order, so it has left the page.
            assert_eq!(app.renderer_count(), 0);
            assert_eq!(app.permissions.current_prompt(), None, "{url}");
        }
    }

    #[test]
    fn permission_prompt_takes_deliberate_answers_only() {
        use crate::local_network::{Access, Initiator};
        let dir = std::env::temp_dir().join(format!("spiral-m334-prompt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let open = || {
            let config = WindowConfig {
                history_dir: Some(dir.clone()),
                ..WindowConfig::default()
            };
            ShellApp::new(config, fixture_by_name("alpha").expect("alpha")).expect("open")
        };
        let page = Initiator::new("https://app.example:443");
        page.record_navigation("app.example", 443, "8.8.8.8".parse().unwrap());
        let router = ["192.168.1.1".parse().unwrap()];

        let mut app = open();
        let start = Instant::now();
        assert!(
            !app.prompt_key(KeyCode::KeyY, false, start),
            "nothing to answer"
        );
        let ask = |app: &ShellApp| app.permissions.check(&page, SHELL_TAB_ID, &router);
        assert_eq!(ask(&app), Access::Pending);
        app.sync_prompt(start);
        assert!(app.shown_prompt.is_none(), "not over a trusted page");
        app.kind = PageKind::Remote;
        app.sync_prompt(start);
        assert!(app.shown_prompt.is_some());
        // Too soon after it appeared: swallowed, not an answer.
        assert!(app.prompt_key(KeyCode::KeyY, false, start + PROMPT_ARM_DELAY / 2));
        assert_eq!(ask(&app), Access::Pending);
        let armed = start + PROMPT_ARM_DELAY;
        assert!(!app.prompt_key(KeyCode::KeyA, false, armed), "not its key");
        assert!(app.prompt_key(KeyCode::KeyY, true, armed), "held key");
        assert_eq!(ask(&app), Access::Pending);
        assert!(app.prompt_key(KeyCode::KeyY, false, armed));
        assert_eq!(ask(&app), Access::Allowed);
        app.sync_prompt(armed);
        assert!(app.shown_prompt.is_none());
        // Still held once the prompt has gone.
        assert!(app.prompt_key(KeyCode::Escape, true, armed));
        assert!(!app.prompt_key(KeyCode::Escape, false, armed));

        // Remembered across a restart, outside the directory
        // renderers can write.
        assert_eq!(ask(&open()), Access::Allowed);
        assert!(dir.join("local-network.txt").is_file());
        assert!(!dir
            .join(RENDERER_PROFILE_SUBDIR)
            .join("local-network.txt")
            .exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn permissions_view_lists_flips_and_resets() {
        use crate::local_network::{Access, Initiator, NetworkPermission};
        let dir = std::env::temp_dir().join(format!("spiral-m336-view-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let config = WindowConfig {
            history_dir: Some(dir.clone()),
            ..WindowConfig::default()
        };
        let mut app =
            ShellApp::new(config, fixture_by_name("alpha").expect("alpha")).expect("open");
        let page = Initiator::new("https://app.example:443");
        page.record_navigation("app.example", 443, "8.8.8.8".parse().unwrap());
        let router = ["192.168.1.1".parse().unwrap()];
        let loopback = ["127.0.0.1".parse().unwrap()];

        // Save one allow and one block through the prompt path.
        assert_eq!(
            app.permissions.check(&page, SHELL_TAB_ID, &router),
            Access::Pending
        );
        let prompt = app.permissions.current_prompt().unwrap();
        app.permissions.answer(&prompt, PromptAnswer::Allow);
        assert_eq!(
            app.permissions.check(&page, SHELL_TAB_ID, &loopback),
            Access::Pending
        );
        let prompt = app.permissions.current_prompt().unwrap();
        app.permissions.answer(&prompt, PromptAnswer::Block);

        // Open the view: both answers listed, the first selected.
        app.begin_permissions_view();
        let shown = app.shown_permissions.as_ref().expect("view open");
        assert_eq!(shown.rows.len(), 2);
        assert_eq!(shown.selected, 0);
        assert_eq!(shown.rows[0].permission, NetworkPermission::LocalNetwork);
        assert!(shown.rows[0].allowed);
        assert_eq!(shown.rows[1].permission, NetworkPermission::LoopbackNetwork);
        assert!(!shown.rows[1].allowed);

        // The view is modal: keys it does not own are still
        // consumed, a held key never acts, Escape closes it.
        assert!(app.permissions_view_key(KeyCode::KeyA, false));
        assert!(app.shown_permissions.is_some());
        assert!(app.permissions_view_key(KeyCode::Space, true));
        assert!(app.shown_permissions.as_ref().unwrap().rows[0].allowed);
        assert!(app.permissions_view_key(KeyCode::Escape, false));
        assert!(app.shown_permissions.is_none());
        assert!(!app.permissions_view_key(KeyCode::Escape, false));

        // Reopen and flip the selected (local-network) row to block.
        app.begin_permissions_view();
        assert!(app.permissions_view_key(KeyCode::Space, false));
        let shown = app.shown_permissions.as_ref().unwrap();
        assert_eq!(shown.rows.len(), 2);
        assert!(!shown.rows[0].allowed);
        // A revoked permission applies to the next connect.
        match app.permissions.check(&page, SHELL_TAB_ID, &router) {
            Access::Denied(why) => assert!(why.contains("blocked"), "{why}"),
            other => panic!("flipped to block, got {other:?}"),
        }

        // Move to the second row and reset it: the list shrinks and
        // the next connect asks again.
        assert!(app.permissions_view_key(KeyCode::ArrowDown, false));
        assert_eq!(app.shown_permissions.as_ref().unwrap().selected, 1);
        assert!(app.permissions_view_key(KeyCode::Delete, false));
        let shown = app.shown_permissions.as_ref().unwrap();
        assert_eq!(shown.rows.len(), 1);
        assert_eq!(shown.selected, 0);
        assert_eq!(
            app.permissions.check(&page, SHELL_TAB_ID, &loopback),
            Access::Pending
        );
        // Selection cannot run past either end.
        assert!(app.permissions_view_key(KeyCode::ArrowDown, false));
        assert_eq!(app.shown_permissions.as_ref().unwrap().selected, 0);
        assert!(app.permissions_view_key(KeyCode::ArrowUp, false));
        assert_eq!(app.shown_permissions.as_ref().unwrap().selected, 0);
        app.shown_permissions = None;

        // Flip and reset both persisted outside the renderer directory.
        let reloaded = LocalNetworkAccess::interactive(Some(dir.join("local-network.txt")));
        let saved = reloaded.saved_permissions();
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0].permission, NetworkPermission::LocalNetwork);
        assert!(!saved[0].allowed);
        assert!(!dir
            .join(RENDERER_PROFILE_SUBDIR)
            .join("local-network.txt")
            .exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn permissions_view_renders_rows_and_keeps_the_end_of_a_long_origin() {
        use crate::local_network::NetworkPermission;
        let row = |origin: &str, allowed: bool| SavedPermission {
            origin: origin.to_string(),
            permission: NetworkPermission::LoopbackNetwork,
            allowed,
        };
        let empty = render_permissions_view(&[], 0).expect("renders");
        let one =
            render_permissions_view(&[row("https://app.example:443", true)], 0).expect("renders");
        let two = render_permissions_view(
            &[
                row("https://app.example:443", true),
                row("https://b.example:443", false),
            ],
            1,
        )
        .expect("renders");
        // One line per row plus header and legend (the empty view
        // and the one-row view both carry three lines).
        assert_eq!(one.height(), empty.height());
        assert!(two.height() > one.height());
        // Both fit the shell's default window.
        assert!(two.width() <= WindowConfig::default().width);
        // The selection marker changes the pixels.
        let other = render_permissions_view(
            &[
                row("https://app.example:443", true),
                row("https://b.example:443", false),
            ],
            0,
        )
        .expect("renders");
        assert_ne!(two.pixels(), other.pixels());
        // A long origin keeps its identifying end, like the prompt:
        // two origins sharing their last characters render alike.
        let long = |pad: &str| format!("https://{}.evil.example:443", pad.repeat(18));
        let bank =
            render_permissions_view(&[row(&long("bank.example."), true)], 0).expect("renders");
        assert!(bank.width() <= WindowConfig::default().width);
        let same_end = format!("https://x.{}", &long("bank.example.")[8..]);
        let other = render_permissions_view(&[row(&same_end, true)], 0).expect("renders");
        assert_eq!(bank.pixels(), other.pixels());
    }

    #[test]
    fn prompt_is_legible_and_keeps_the_end_of_a_long_origin() {
        let render = |origin: &str| {
            let frame = render_prompt(&PermissionPrompt {
                origin: origin.to_string(),
                permission: crate::local_network::NetworkPermission::LoopbackNetwork,
                tab_id: SHELL_TAB_ID,
            })
            .expect("renders");
            if let Ok(dir) = std::env::var("SPIRAL_PROMPT_PNG_DIR") {
                let name = format!("prompt-{}.png", origin.len());
                std::fs::write(Path::new(&dir).join(name), encode_png(&frame).unwrap()).unwrap();
            }
            frame
        };
        let frame = render("https://app.example:443");
        assert_eq!(frame.height(), PROMPT_HEIGHT);
        // The first letter reads as an upright "h": its stem fills
        // the left column, its arch stays in the lower rows.
        let inked = |x: u32, y: u32| {
            let at = |v| PROMPT_MARGIN + v * PROMPT_SCALE;
            frame.pixels()[(at(y) * frame.width() + at(x)) as usize][0] == 0
        };
        assert!((0..7).all(|y| inked(0, y)), "stem");
        assert!(!inked(4, 0) && inked(4, 6), "arch");

        // Same registrable end, different padding: same prompt.
        let long = |pad: &str| format!("https://{}.evil.example:443", pad.repeat(18));
        let bank = render(&long("bank.example."));
        assert_eq!(
            bank.pixels()[..(bank.width() * 30) as usize],
            render(&format!("https://x.{}", &long("bank.example.")[8..])).pixels()
                [..(bank.width() * 30) as usize]
        );
        // Both fit the shell's default window.
        assert!(bank.width() <= WindowConfig::default().width);
    }

    #[test]
    fn renderers_get_their_own_profile_directory() {
        let dir = std::env::temp_dir().join(format!("spiral-m334-profile-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("hsts.txt"), "old").unwrap();
        let renderer = renderer_profile_dir(&dir);
        assert_ne!(renderer, dir);
        assert_eq!(
            std::fs::read_to_string(renderer.join("hsts.txt")).unwrap(),
            "old"
        );
        assert!(!dir.join("hsts.txt").exists());
        // Never overwrites a store already there.
        std::fs::write(dir.join("hsts.txt"), "stale").unwrap();
        renderer_profile_dir(&dir);
        assert_eq!(
            std::fs::read_to_string(renderer.join("hsts.txt")).unwrap(),
            "old"
        );
        std::fs::remove_dir_all(&dir).unwrap();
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
        let loads_before = app.session_page_loads();
        assert!(loads_before > 0, "fixture opens count as session loads");
        app.navigate_to(&url).expect("navigate loopback");
        // The fetch/render happened in the renderer process:
        // this process never loaded a page into its own session.
        assert_eq!(app.session_page_loads(), loads_before);
        // Generous deadline: since M3-08 the renderer spawns
        // confined, and the Windows applicator's first-spawn
        // ACL grants on CI runners legitimately take tens of
        // seconds (ADR 0028 known cost; the spawn ready
        // handshake allows 120s). The 15s budget predates
        // confined spawning.
        let deadline = std::time::Instant::now() + Duration::from_secs(90);
        while !app.poll_renderer() {
            assert!(
                app.navigation_error().is_none(),
                "navigation failed: {:?}",
                app.navigation_error()
            );
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for the renderer frame"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(app.session_page_loads(), loads_before);
        assert_eq!(app.document_title().as_deref(), Some("Loopback Page"));
        assert_eq!(app.current_url(), url);
        assert_eq!(app.history.recent(1)[0].url, url);
        assert_eq!(app.history.recent(1)[0].title, "Loopback Page");
        assert_eq!(app.renderer_count(), 1);
        let has_text = app
            .frame()
            .pixels()
            .iter()
            .any(|px| *px != [255, 255, 255, 255]);
        assert!(has_text, "presented frame should carry the page text");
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

    fn fake_active_download(app: &mut ShellApp, id: u64) -> DownloadCancel {
        let cancel = DownloadCancel::new();
        app.active_download = Some(ActiveDownload {
            id,
            url: "https://a.example/file.bin".to_string(),
            filename: "file.bin".to_string(),
            offer: None,
            progress: DownloadProgress {
                bytes: 0,
                total: None,
            },
            cancel: cancel.clone(),
        });
        app.refresh_download_status();
        cancel
    }

    #[test]
    fn start_download_current_refuses_fixture_pages() {
        let alpha = fixture_by_name("alpha").expect("alpha");
        let mut app = ShellApp::new(WindowConfig::default(), alpha).expect("shell app");
        match app.start_download_current() {
            Err(WindowError::Download(message)) => {
                assert!(message.contains("fixture"), "{message}");
            }
            other => panic!("expected fixture download refusal, got {other:?}"),
        }
        assert!(app.active_download().is_none());
        assert_eq!(app.last_download(), None);
        assert!(!app.cancel_download());
        assert!(!app.poll_downloads());
    }

    #[test]
    fn download_progress_and_notice_reach_the_status_strip() {
        let alpha = fixture_by_name("alpha").expect("alpha");
        let mut app = ShellApp::new(WindowConfig::default(), alpha).expect("shell app");
        let cancel = fake_active_download(&mut app, 1);
        app.active_download.as_mut().expect("active").progress = DownloadProgress {
            bytes: 512,
            total: Some(4096),
        };
        app.refresh_download_status();
        assert_eq!(app.status_line(), "Downloading file.bin: 512 of 4096 bytes");
        assert_eq!(
            app.active_download().expect("active").progress,
            DownloadProgress {
                bytes: 512,
                total: Some(4096)
            }
        );
        assert_eq!(app.active_download().expect("active").filename, "file.bin");
        // Cancellation shows while the worker stops, then the final
        // notice replaces the activity.
        app.cancel_download();
        assert!(cancel.is_cancelled());
        assert_eq!(app.status_line(), "Cancelling file.bin...");
        app.active_download = None;
        for (state, expected) in [
            (DownloadState::Complete, "Saved file.bin (512 bytes)"),
            (DownloadState::Cancelled, "Download cancelled: file.bin"),
            (
                DownloadState::Failed("network: offline".to_string()),
                "Download failed: file.bin: network: offline",
            ),
        ] {
            app.last_download = Some(DownloadNotice {
                url: "https://a.example/file.bin".to_string(),
                filename: "file.bin".to_string(),
                dest: (state == DownloadState::Complete).then(|| PathBuf::from("/d/file.bin")),
                bytes: 512,
                state,
            });
            app.refresh_download_status();
            assert_eq!(app.status_line(), expected);
            assert!(app.shows_status_strip());
        }
        assert!(app.status_strip_pixels().is_some());
    }

    #[test]
    fn escape_cancels_a_download_before_closing_the_window() {
        let alpha = fixture_by_name("alpha").expect("alpha");
        let mut app = ShellApp::new(WindowConfig::default(), alpha).expect("shell app");
        let cancel = fake_active_download(&mut app, 1);
        assert!(
            !app.handle_escape_key(),
            "the window stays open while cancelling"
        );
        assert!(cancel.is_cancelled());
        // Clicking the strip's Cancel zone cancels too.
        let cancel = fake_active_download(&mut app, 2);
        app.click_at(270.0, app.viewport.1 - 4.0);
        assert!(cancel.is_cancelled());
    }

    fn sample_approval(parameters: serde_json::Value) -> PendingApproval {
        PendingApproval {
            reference: "ref-1".to_string(),
            tool: "click".to_string(),
            parameters,
            summary: "Click".to_string(),
            reason: "needs approval".to_string(),
        }
    }

    #[test]
    fn approval_prompt_shows_exact_action_and_parameters() {
        let approval = sample_approval(serde_json::json!({"selector": "#go"}));
        let lines = approval_prompt_lines(&approval).expect("lines");
        assert_eq!(lines[0], "Agent asks to run: click");
        assert!(lines.contains(&"parameters:".to_string()));
        assert!(
            lines
                .iter()
                .any(|line| line.contains("{\"selector\":\"#go\"}")),
            "{lines:?}"
        );
        assert_eq!(
            lines.last().map(String::as_str),
            Some("Y: allow    N: block    Esc: refuse")
        );
        let frame = render_approval_prompt(&approval).expect("renders");
        assert!(frame.width() <= WindowConfig::default().width);
        assert!(frame.height() > PROMPT_HEIGHT);

        // Non-ASCII values stay exact as visible escapes; over-long
        // parameters refuse the prompt rather than shortening it.
        let escaped = prompt_escape("caf\u{e9}");
        assert_eq!(escaped, "caf\\u00e9");
        let huge = sample_approval(serde_json::json!({"text": "a".repeat(2_000)}));
        assert!(approval_prompt_lines(&huge).is_err());
    }

    #[test]
    fn approval_prompt_takes_deliberate_answers_only() {
        let alpha = fixture_by_name("alpha").expect("alpha");
        let mut app = ShellApp::new(WindowConfig::default(), alpha).expect("open");
        let start = Instant::now();
        let approval = sample_approval(serde_json::json!({"selector": "#go"}));
        let frame = render_approval_prompt(&approval).expect("renders");
        app.shown_approval = Some(ShownApproval {
            approval,
            since: start,
            frame,
        });
        assert!(!app.approval_key(KeyCode::KeyA, false, start));
        assert!(app.approval_key(KeyCode::KeyY, false, start + PROMPT_ARM_DELAY / 2));
        assert!(app.shown_approval.is_some(), "too early is swallowed");
        let armed = start + PROMPT_ARM_DELAY;
        assert!(app.approval_key(KeyCode::KeyY, true, armed), "held key");
        assert!(app.shown_approval.is_some(), "held key never answers");
        assert!(app.approval_key(KeyCode::KeyN, false, armed));
        assert!(app.shown_approval.is_none());
        // Still held once the prompt has gone: consumed, not leaked.
        assert!(app.approval_key(KeyCode::Escape, true, armed));
        assert!(!app.approval_key(KeyCode::Escape, false, armed));
    }
}
