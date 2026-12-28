//! Spiral Browser — Core Types
//!
//! Shared types and IPC protocol for the Spiral Browser.

use std::collections::HashMap;
use std::net::IpAddr;

use serde::{Deserialize, Serialize};

pub mod url;
pub mod url_search_params;

pub use url::{Host, Url, UrlParseError};
pub use url_search_params::UrlSearchParams;

/// Unique identifier for a browser tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TabId(pub u64);

impl std::fmt::Display for TabId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Unique identifier for a render node.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct RenderNodeId(pub u64);

/// RGBA colour with 8-bit sRGB channels and a linear `[0.0, 1.0]` alpha.
///
/// This is the canonical colour type used across all Spiral crates.
/// `spiral-paint` re-exports it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Color {
    /// Red channel.
    pub r: u8,
    /// Green channel.
    pub g: u8,
    /// Blue channel.
    pub b: u8,
    /// Alpha channel in `[0.0, 1.0]`.
    pub a: f32,
}

impl Color {
    /// Fully opaque black.
    pub const BLACK: Self = Self {
        r: 0,
        g: 0,
        b: 0,
        a: 1.0,
    };
    /// Fully opaque white.
    pub const WHITE: Self = Self {
        r: 255,
        g: 255,
        b: 255,
        a: 1.0,
    };
    /// Fully transparent black.
    pub const TRANSPARENT: Self = Self {
        r: 0,
        g: 0,
        b: 0,
        a: 0.0,
    };

    /// Parse a `#RRGGBB` hex string. Returns `None` on malformed input.
    #[must_use]
    pub fn from_hex(s: &str) -> Option<Self> {
        let b = s.as_bytes();
        if b.len() < 7 || b[0] != b'#' {
            return None;
        }
        let r = u8::from_str_radix(core::str::from_utf8(&b[1..3]).ok()?, 16).ok()?;
        let g = u8::from_str_radix(core::str::from_utf8(&b[3..5]).ok()?, 16).ok()?;
        let b_ch = u8::from_str_radix(core::str::from_utf8(&b[5..7]).ok()?, 16).ok()?;
        Some(Self {
            r,
            g,
            b: b_ch,
            a: 1.0,
        })
    }
}

/// Browser configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BrowserConfig {
    /// Homepage URL.
    pub homepage: String,
    /// Proxy configuration.
    pub proxy: Option<String>,
    /// Default font size in pixels.
    pub font_size: f32,
    /// Accent color.
    pub accent_color: AccentColor,
    /// Dark mode preference.
    pub dark_mode: bool,
    /// Tab position.
    pub tab_position: TabPosition,
    /// Auto-hide chrome.
    pub auto_hide_chrome: bool,
    /// Sandbox renderer processes.
    pub sandbox_renderer: bool,
}

impl Default for BrowserConfig {
    fn default() -> Self {
        Self {
            homepage: "about:blank".to_string(),
            proxy: None,
            font_size: 16.0,
            accent_color: AccentColor::Indigo,
            dark_mode: true,
            tab_position: TabPosition::Left,
            auto_hide_chrome: true,
            sandbox_renderer: true,
        }
    }
}

/// Accent color for the browser theme.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AccentColor {
    Indigo,
    Violet,
    Emerald,
    Sky,
    Amber,
    Rose,
}

/// Tab position in the browser UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TabPosition {
    Left,
    Right,
    Top,
}

/// IPC message envelope.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum IPCMessage {
    /// Browser to renderer message.
    BrowserToRenderer(BrowserToRenderer),
    /// Renderer to browser message.
    RendererToBrowser(RendererToBrowser),
    /// Process-to-process handshake (used by renderer on connect).
    Hello(HelloMessage),
}

/// Handshake payload exchanged when a renderer process connects.
///
/// Sent as `IPCMessage::Hello(HelloMessage)` immediately after the transport
/// is established. The renderer identifies itself and announces its initial
/// viewport; the browser replies with a `BrowserToRenderer::Resize` and a
/// `BrowserToRenderer::Navigate` for the tab's current URL.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HelloMessage {
    /// Tab this renderer is bound to.
    pub tab_id: TabId,
    /// Protocol version the renderer speaks.
    pub protocol_version: u32,
    /// Initial viewport width in logical pixels.
    pub viewport_width: f32,
    /// Initial viewport height in logical pixels.
    pub viewport_height: f32,
}

impl HelloMessage {
    /// Current protocol version. Bump on breaking changes to `IPCMessage`.
    ///
    /// Version 2 (M2-13): the transport framing gained a per-frame
    /// checksum and an enforced length cap, so a version-1 peer's
    /// frames no longer decode — the handshake refuses it loudly
    /// instead of deserialising garbage.
    ///
    /// Version 3 (M3-19): `RendererToBrowser::Frame` joins the
    /// protocol — a renderer returns finished RGBA pixels for a
    /// navigation instead of only announcing completion. A
    /// version-2 peer has no `Frame` variant, so the handshake
    /// refuses it before any other message is exchanged.
    ///
    /// Version 4 (M3-34, ADR 0039): the renderer's spawn contract
    /// gains the socket broker channel (`--broker`,
    /// `--broker-token`); a renderer dials only through it
    /// ([`BrokerRequest`]). A version-3 renderer would dial
    /// directly, which the sandbox is about to deny, so the
    /// handshake refuses it.
    ///
    /// Version 5 (M3-27): agent/MCP page actions join the
    /// protocol ([`BrowserToRenderer::AgentRequest`] /
    /// [`RendererToBrowser::AgentResult`]) so tool effects run
    /// against the renderer's DOM while the gate and ledger
    /// stay in the browser process. A version-4 peer has no
    /// such variants, so the handshake refuses it.
    ///
    /// Version 6 (M3-49): [`BrowserToRenderer::Navigate`] names the
    /// page that started the navigation. A version-5 renderer would
    /// send `SameSite=Strict` cookies whatever that page was, so the
    /// handshake refuses it.
    ///
    /// Version 7 (M3-59): a failed load says why
    /// ([`AgentErrorKind::Load`], [`AgentErrorKind::Download`]) and
    /// [`AgentAction::PageStatus`] joins the protocol. A version-6
    /// peer decodes none of them, so the handshake refuses it.
    ///
    /// Version 8 (M3-56 round 2): [`BrokerRequest::Connect`]
    /// names the URL scheme, so the browser can record the
    /// dialled origin (scheme + host + port) of every hop —
    /// including redirects — for cookie mediation. A version-7
    /// peer's dials would record no scheme and misjudge
    /// first-party partitions, so the handshake refuses it.
    ///
    /// Version 10 (M3-54): [`BrowserToRenderer::Click`] and
    /// [`BrowserToRenderer::Hover`] carry pointer positions
    /// to the renderer (which hit-tests and answers link
    /// requests with [`RendererToBrowser::RequestNavigate`]
    /// and hovers with [`RendererToBrowser::LinkHover`]);
    /// [`BrowserToRenderer::Resize`] gained `respond` so
    /// spawn/reuse announcements do not repaint. A version-9
    /// peer has no pointer path, so the handshake refuses it.
    ///
    /// Version 9 (M3-53): [`BrowserToRenderer::Resize`] names
    /// the display scale factor, a new
    /// [`BrowserToRenderer::Scroll`] message moves the
    /// viewport over the laid-out page, and
    /// [`RendererToBrowser::Frame`] reports the page height
    /// and the scroll offset it was painted at. A version-8
    /// peer renders a fixed viewport at scale 1 with no
    /// scrolling, so the handshake refuses it.
    ///
    /// Version 11 (M3-55): window form interaction —
    /// [`BrowserToRenderer::FieldClick`], `FieldText` and
    /// `FieldKey` drive the focused field in the renderer,
    /// answered by [`RendererToBrowser::FieldAck`] (with an
    /// optional [`WindowSubmitPlan`]);
    /// [`BrowserToRenderer::WindowSubmitPost`] submits a
    /// prepared POST body in the renderer and adopts the
    /// response there. A version-10 peer has no field path,
    /// so the handshake refuses it.
    /// Version 12 (M3-37): [`RendererToBrowser::NavigationRedirect`]
    /// reports a cross-origin navigation redirect so the browser
    /// swaps to the destination site's renderer.
    ///
    /// Version 13 (M3-71): [`BrowserToRenderer::Pump`] asks the
    /// renderer to run one bounded step of the presented page's
    /// retained event loop (due timers, then microtasks) and
    /// repaint if anything changed. A version-12 renderer has no
    /// retained loop and would drop the message, so the
    /// handshake refuses it.
    ///
    /// Version 14 (M3-87, ADR 0050): a navigation may send two
    /// [`RendererToBrowser::Frame`] messages — an early frame
    /// after first paint and a settled frame once images have
    /// loaded — before its `NavigateComplete`, which still
    /// arrives only at full settle. The shapes are unchanged,
    /// but a version-13 browser would misread the second frame
    /// as the next exchange's reply, so the handshake refuses it.
    pub const PROTOCOL_VERSION: u32 = 14;
}

/// What a brokered connection is for (M3-34, ADR 0039). The
/// browser decides what each purpose may reach; the renderer's
/// claim only selects which rule applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BrokerPurpose {
    /// A hop of the tab's in-flight top-level navigation
    /// (including its redirects).
    Navigation,
    /// A WebSocket opened by the tab's committed document; subject
    /// to Local Network Access.
    WebSocket,
    /// Any other fetch by the tab's committed document; subject to
    /// Local Network Access, never covered by a navigation grant.
    Subresource,
}

/// Renderer → browser message on the socket broker channel
/// (`spiral-socket-handoff` frames, postcard-encoded).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum BrokerRequest {
    /// First frame on the channel: the per-spawn token the browser
    /// passed on the renderer's argv. Anything else first, or a
    /// wrong token, closes the channel.
    Hello {
        /// The token, as given on the command line.
        token: String,
    },
    /// Dial `host:port` for `tab_id`.
    Connect {
        /// Request id, echoed in the reply.
        id: u64,
        /// The tab the connection serves.
        tab_id: TabId,
        /// Host name or IP literal (never resolved by the renderer).
        host: String,
        /// Port.
        port: u16,
        /// The URL scheme (`http`/`https`/`ws`/`wss`): lets the
        /// browser record the dialled origin for cookie
        /// mediation (M3-56 round 2).
        scheme: String,
        /// What the connection is for.
        purpose: BrokerPurpose,
    },
    /// Ask for the `Cookie` header value for a request to
    /// `url` (M3-56, ADR 0046): the browser-owned cookie
    /// store answers from its own records (spawn site,
    /// recorded initiator and target), never from
    /// renderer claims alone.
    CookieQuery {
        /// Request id, echoed in the reply.
        id: u64,
        /// The tab the request serves.
        tab_id: TabId,
        /// The request URL the client is about to dial.
        url: String,
        /// The hop is a top-level navigation/fetch.
        top_level: bool,
        /// The request method is GET.
        method_is_get: bool,
        /// The client's own SameSite verdict for this
        /// request (M3-56 round 4): it may only narrow —
        /// the broker ANDs it with its own record-based
        /// verdict, never the other way round.
        client_same_site: bool,
        /// The client computed a partitioned storage key
        /// for this request (round 4): likewise narrowing
        /// only — a partitioned claim vetoes first-party
        /// treatment even where broker records would allow.
        client_partitioned: bool,
    },
    /// Hand `Set-Cookie` header values from a response to
    /// `url` to the browser-owned store (M3-56): accepted
    /// only when the browser has dialled that origin for
    /// this tab at any earlier point.
    CookieStore {
        /// Request id, echoed in the reply.
        id: u64,
        /// The tab the response serves.
        tab_id: TabId,
        /// The URL the response came from.
        url: String,
        /// Raw `Set-Cookie` header values.
        headers: Vec<String>,
        /// The client computed a partitioned storage key
        /// for this response (M3-56 round 4): narrowing
        /// only — a partitioned claim vetoes first-party
        /// storage even where broker records would allow.
        client_partitioned: bool,
    },
}

/// Why the browser did not hand over a connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BrokerFailure {
    /// The host did not resolve.
    Dns,
    /// Browser policy refused it (egress policy, no navigation in
    /// flight for the tab, budget spent, purpose not permitted).
    Denied,
    /// Local Network Access refused it.
    LocalNetworkAccess,
    /// The user is being asked for a Local Network Access
    /// permission; ask again shortly.
    PermissionPending,
    /// The peer refused the connection.
    Refused,
    /// The connect timed out.
    TimedOut,
    /// No route to the peer.
    Unreachable,
    /// Any other failure.
    Other,
}

/// Browser → renderer message on the socket broker channel. A
/// `Connected` frame carries the connected socket.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum BrokerReply {
    /// The socket attached to this frame is connected to the
    /// requested host.
    Connected {
        /// The request id.
        id: u64,
    },
    /// No connection; `message` is for logs and error pages.
    Failed {
        /// The request id.
        id: u64,
        /// Failure class.
        kind: BrokerFailure,
        /// Human-readable detail.
        message: String,
    },
    /// Answer to a `CookieQuery`: the `Cookie` header value
    /// to send (empty when nothing may be sent).
    Cookies {
        /// The request id.
        id: u64,
        /// The header value (never logged by either side).
        header: String,
    },
    /// Acknowledgement of a `CookieStore` hand-off.
    CookieStored {
        /// The request id.
        id: u64,
    },
}

/// Largest framebuffer dimension (pixels, either axis) a
/// `RendererToBrowser::Frame` may declare. Viewports in Spiral are
/// far below this; the bound exists so an untrusted renderer cannot
/// make the browser allocate against a hostile header.
pub const MAX_FRAME_DIMENSION: u32 = 4096;

/// Largest RGBA payload (bytes) a single `Frame` message may carry:
/// 16 MiB, a quarter of the transport's `MAX_FRAME_LEN`. A
/// 1024x768 frame is 3 MiB, so real viewports sit well under this.
pub const MAX_FRAME_RGBA_LEN: usize = 16 * 1024 * 1024;

/// Validate a `Frame` pixel payload against its declared dimensions.
///
/// The browser process trusts nothing a renderer sends: dimensions
/// must be non-zero and within [`MAX_FRAME_DIMENSION`], and the
/// payload must be exactly `width * height * 4` bytes and at most
/// [`MAX_FRAME_RGBA_LEN`] bytes. Checked arithmetic throughout —
/// an overflowing product is a refusal, never a wrap.
///
/// # Errors
///
/// Returns a human-readable refusal reason for any violation.
pub fn validate_frame_rgba(
    width: u32,
    height: u32,
    rgba: &[u8],
) -> std::result::Result<(), String> {
    if width == 0 || height == 0 {
        return Err(format!(
            "frame dimensions must be non-zero, got {width}x{height}"
        ));
    }
    if width > MAX_FRAME_DIMENSION || height > MAX_FRAME_DIMENSION {
        return Err(format!(
            "frame dimensions {width}x{height} exceed the {MAX_FRAME_DIMENSION}px limit"
        ));
    }
    if rgba.len() > MAX_FRAME_RGBA_LEN {
        return Err(format!(
            "frame payload is {} bytes, over the {MAX_FRAME_RGBA_LEN}-byte limit",
            rgba.len()
        ));
    }
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or_else(|| format!("frame dimensions {width}x{height} overflow"))?;
    if rgba.len() != expected {
        return Err(format!(
            "frame payload is {} bytes, expected exactly {expected} for {width}x{height}",
            rgba.len()
        ));
    }
    Ok(())
}

/// Messages from browser process to renderer process.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum BrowserToRenderer {
    /// Navigate to a URL.
    Navigate {
        /// Tab to navigate.
        tab_id: TabId,
        /// Destination URL.
        url: String,
        /// The page that started this navigation, or `None` when
        /// the user or agent named the address. Cookies marked
        /// `SameSite=Strict` are withheld when its site differs
        /// from the destination's.
        initiator: Option<String>,
    },
    /// Navigate to a URL with a reduced cumulative redirect budget
    /// after one or more cross-origin renderer swaps (M3-37).
    NavigateWithRedirects {
        /// Tab to navigate.
        tab_id: TabId,
        /// Destination URL.
        url: String,
        /// The page that started this navigation, or `None` when
        /// the user or agent named the address.
        initiator: Option<String>,
        /// Remaining redirect hops allowed for this navigation
        /// (cumulative across renderer swaps, max 5).
        max_redirects: u8,
    },
    /// Update DOM operations.
    UpdateDOM {
        /// Target tab.
        tab_id: TabId,
        /// Root node of the diff.
        node_id: u64,
        /// Operations to apply.
        operations: Vec<DomOp>,
    },
    /// Resize the viewport.
    Resize {
        /// Tab to resize.
        tab_id: TabId,
        /// New width in logical pixels.
        width: f32,
        /// New height in logical pixels.
        height: f32,
        /// Display scale factor (device pixels per logical
        /// pixel, M3-53): frames are painted at this scale
        /// so text stays sharp on HiDPI displays.
        scale: f32,
        /// Repaint and answer with a `Frame` (a window
        /// resize of the presented page), or only record
        /// the viewport for the navigation that follows
        /// (spawn/reuse announcement, M3-53 round 1;
        /// shaped by protocol v10).
        respond: bool,
    },
    /// A pointer click at viewport-logical `(x, y)` on the
    /// presented page (M3-54): the renderer hit-tests its
    /// laid-out page and either asks to navigate (link) or
    /// answers `LinkHover { url: None }` as the miss ack.
    Click {
        /// Tab receiving the click.
        tab_id: TabId,
        /// Viewport-relative x in logical pixels.
        x: f32,
        /// Viewport-relative y in logical pixels.
        y: f32,
    },
    /// The pointer moved to viewport-logical `(x, y)`
    /// (M3-54): answered with `LinkHover` naming the link
    /// under the pointer, if any.
    Hover {
        /// Tab hovered over.
        tab_id: TabId,
        /// Viewport-relative x in logical pixels.
        x: f32,
        /// Viewport-relative y in logical pixels.
        y: f32,
    },
    /// A pointer click at viewport-logical `(x, y)` on a
    /// form control (M3-55): the renderer focuses/activates
    /// the hit control and answers `FieldAck`. Sent before
    /// `Click` so link handling stays untouched when no
    /// control is hit.
    FieldClick {
        /// Tab receiving the click.
        tab_id: TabId,
        /// Viewport-relative x in logical pixels.
        x: f32,
        /// Viewport-relative y in logical pixels.
        y: f32,
    },
    /// Committed text input (system IME commit, paste, or a
    /// logical-key character) for the focused field
    /// (M3-55). Answered by `FieldAck`.
    FieldText {
        /// Tab receiving the text.
        tab_id: TabId,
        /// Text to insert at the caret.
        text: String,
    },
    /// A named key press for the focused field (M3-55):
    /// Tab focus movement, Enter submission, editing and
    /// caret keys. Answered by `FieldAck`.
    FieldKey {
        /// Tab receiving the key.
        tab_id: TabId,
        /// The key.
        key: FieldKey,
    },
    /// POST a prepared window form body in this renderer
    /// and adopt the response as the current page (M3-55),
    /// answered with the usual `Frame` + `NavigateComplete`
    /// navigation pair. The browser validated the plan
    /// (scheme, initiator, trusted hosts) before sending.
    WindowSubmitPost {
        /// Tab submitting.
        tab_id: TabId,
        /// Submission target URL (validated by the browser).
        url: String,
        /// Form-encoded body.
        body: String,
        /// Submitting document URL (the page that started
        /// the submission; its policies travel with the plan
        /// so the destination renderer judges the fetch
        /// under them — round 2).
        source_url: String,
        /// Submitting document's CSP header values.
        csp_policies: Vec<String>,
        /// Submitting document's Referrer-Policy, if any.
        referrer_policy: Option<String>,
    },
    /// Scroll the laid-out page so `scroll_y` (logical
    /// pixels from the page top) is the viewport's top
    /// (M3-53). Answered with a fresh `Frame` painted at
    /// that offset; the browser clamps the offset to the
    /// reported page height before sending.
    Scroll {
        /// Tab to scroll.
        tab_id: TabId,
        /// Desired vertical scroll offset in logical pixels.
        scroll_y: f32,
    },
    /// Run one bounded step of the presented page's retained
    /// event loop (M3-71): fire due timers and drain microtasks
    /// under the renderer's per-callback deadline, then answer
    /// with a repainted `Frame` when the page changed (or a
    /// bare `NavigateComplete` when it did not, so the browser's
    /// exchange resolves at once). The browser decides when
    /// frames pump; the renderer never self-schedules timers
    /// outside that cadence.
    Pump {
        /// Tab to pump.
        tab_id: TabId,
    },
    /// Input event.
    InputEvent {
        /// Tab receiving the input.
        tab_id: TabId,
        /// Event payload.
        event: InputEvent,
    },
    /// Reload the page.
    Reload {
        /// Tab to reload.
        tab_id: TabId,
    },
    /// Stop loading.
    Stop {
        /// Tab to stop.
        tab_id: TabId,
    },
    /// Run find-in-page for `query` over the tab's parsed DOM
    /// (M3-19 slice 3). Answered by `FindResult`.
    FindText {
        /// Tab to search.
        tab_id: TabId,
        /// Correlates the `FindResult` reply.
        request_id: u64,
        /// Query text.
        query: String,
    },
    /// Advance the tab's find position by `step` matches
    /// (wrapping; `+1` next, `-1` previous). Answered by
    /// `FindResult`.
    FindAdvance {
        /// Tab to search.
        tab_id: TabId,
        /// Correlates the `FindResult` reply.
        request_id: u64,
        /// Matches to advance (sign indicates direction).
        step: i32,
    },
    /// Clear the tab's find state.
    FindClear {
        /// Tab to clear.
        tab_id: TabId,
    },
    /// Run one agent/MCP page action over the tab's parsed
    /// DOM (M3-27). Answered by `AgentResult`. Authorisation
    /// and ledgering happen in the browser process before
    /// this is sent; only the DOM effect runs here.
    AgentRequest {
        /// Tab to act on.
        tab_id: TabId,
        /// Correlates the `AgentResult` reply.
        request_id: u64,
        /// The action to run.
        action: AgentAction,
    },
    /// Log a message to the renderer's logger.
    Log {
        /// Severity.
        level: LogLevel,
        /// Message body.
        message: String,
    },
    /// Acknowledge a previously-issued screenshot request.
    ScreenshotAck {
        /// Request id being acknowledged.
        request_id: u64,
    },
}

/// Messages from renderer process to browser process.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum RendererToBrowser {
    /// Renderer is ready to accept commands for `tab_id`.
    RendererReady {
        /// Tab the renderer is bound to.
        tab_id: TabId,
    },
    /// DOM has finished loading.
    DOMLoaded {
        /// Tab the event refers to.
        tab_id: TabId,
        /// Document title once parsed.
        title: String,
        /// Final URL after redirects.
        url: String,
    },
    /// Load progress update.
    LoadProgress {
        /// Tab the event refers to.
        tab_id: TabId,
        /// Progress in `[0.0, 1.0]`.
        progress: f32,
    },
    /// Navigation completed (full settle, ADR 0050): any early
    /// and settled `Frame` messages for this navigation precede
    /// it, and it is the only completion a navigation sends.
    NavigateComplete {
        /// Tab the event refers to.
        tab_id: TabId,
        /// Final URL.
        url: String,
        /// Document title.
        title: String,
    },
    /// A finished frame for a navigation: the renderer's
    /// rasterised pixels, row-major top-down RGBA8. Sent before
    /// the matching `NavigateComplete` — since protocol v14
    /// (ADR 0050) a navigation may send an early frame after
    /// first paint and a second, settled frame once late
    /// subresources (images) have loaded, both before the one
    /// completion. The browser validates the
    /// payload with [`validate_frame_rgba`] before any use; the
    /// per-message cap there keeps this far under the transport
    /// frame limit.
    Frame {
        /// Tab the frame belongs to.
        tab_id: TabId,
        /// Final URL after redirects.
        url: String,
        /// Document title once parsed.
        title: String,
        /// Framebuffer width in pixels.
        width: u32,
        /// Framebuffer height in pixels.
        height: u32,
        /// RGBA8 pixels, exactly `width * height * 4` bytes.
        rgba: Vec<u8>,
        /// Full laid-out page height in logical pixels
        /// (M3-53): the browser clamps scroll offsets to
        /// it. Finite and non-negative by construction on
        /// the sending side; receivers clamp defensively.
        page_height: f32,
        /// Vertical scroll offset (logical pixels) this
        /// frame was painted at (M3-53).
        scroll_y: f32,
    },
    /// The link under the pointer after a `Hover` (or the
    /// click-miss acknowledgement after a `Click` with no
    /// link hit), M3-54: `url` is the resolved absolute
    /// target, `None` when nothing linked is there.
    LinkHover {
        /// Tab the pointer is over.
        tab_id: TabId,
        /// Resolved link target, if any.
        url: Option<String>,
    },
    /// Answer to a field interaction (M3-55): whether the
    /// focused field handled it, whether any field holds
    /// focus now (the browser routes keys by this), and a
    /// submission plan when the interaction activated one
    /// (Enter in a field, submit-button click). The
    /// browser checks the plan before fetching anything.
    FieldAck {
        /// Tab the interaction belonged to.
        tab_id: TabId,
        /// The field handled the input.
        handled: bool,
        /// A field holds focus after the interaction.
        focused: bool,
        /// Submission to drive, if activated.
        submit: Option<WindowSubmitPlan>,
    },
    /// A window form POST stopped at a cross-site redirect
    /// (M3-55 round 2): the destination renderer did not
    /// follow it (per-site isolation); the browser validates
    /// the target and drives the next hop (POST replay in
    /// the new destination renderer, or a GET navigation).
    FormRedirect {
        /// Tab the submission belongs to.
        tab_id: TabId,
        /// Redirect target URL (renderer-resolved).
        url: String,
        /// Replay as POST (307/308) with `body`; otherwise
        /// the browser navigates GET.
        post_replay: bool,
        /// Body to replay (empty for GET).
        body: String,
    },
    /// A navigation stopped at a cross-origin redirect
    /// (M3-37): the renderer did not follow it (per-site
    /// isolation); the browser validates `url`, counts the
    /// hop against the cumulative redirect budget, and
    /// drives the next hop in the destination site's
    /// renderer with `redirecting_url` as the initiator.
    NavigationRedirect {
        /// Tab the navigation belongs to.
        tab_id: TabId,
        /// Redirect target URL (renderer-resolved).
        url: String,
        /// Redirecting hop URL (used to judge SameSite when
        /// it matches the reporting renderer's site).
        redirecting_url: String,
        /// Number of redirect hops consumed in this renderer
        /// (same-origin hops plus this cross-origin hop).
        hops: u8,
    },
    /// Find-in-page status answering a `FindText`/`FindAdvance`
    /// request: `current` is 1-based (0 when there are no
    /// matches), `total` the match count, both as computed by
    /// the renderer over its own DOM.
    FindResult {
        /// Tab the result belongs to.
        tab_id: TabId,
        /// Correlates the request.
        request_id: u64,
        /// 1-based current match, or 0 when none.
        current: usize,
        /// Total matches.
        total: usize,
    },
    /// Result of an `AgentRequest` (M3-27): the tool-effect
    /// message plus whichever page facts the action produced
    /// (snapshot text, structural signals, an attribute
    /// value, or the URL/title after a form submission).
    AgentResult {
        /// Tab the result belongs to.
        tab_id: TabId,
        /// Correlates the request.
        request_id: u64,
        /// The action's outcome (boxed: the outcome is the
        /// protocol's largest payload shape).
        outcome: Box<AgentOutcome>,
    },
    /// Request navigation (link click, form submission).
    RequestNavigate {
        /// Tab the event refers to.
        tab_id: TabId,
        /// Destination URL.
        url: String,
    },
    /// Console message from JavaScript.
    ConsoleMessage {
        /// Tab the event refers to.
        tab_id: TabId,
        /// Severity.
        level: LogLevel,
        /// Message text.
        text: String,
    },
    /// Input event (mouse, keyboard, scroll) the renderer wants to forward.
    Input {
        /// Tab the event refers to.
        tab_id: TabId,
        /// Event payload.
        event: InputEvent,
    },
    /// Renderer-side screenshot request, e.g. for a thumbnail.
    Screenshot {
        /// Tab the event refers to.
        tab_id: TabId,
        /// Opaque request id to correlate the eventual ack / response.
        request_id: u64,
    },
}

/// A named key for a focused form field (M3-55), sent by
/// the window when a field holds focus (or Tab is pressed
/// with none focused, to enter the page's tab order).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FieldKey {
    /// Move focus to the next (or previous, with Shift)
    /// focusable control in document order.
    Tab {
        /// Shift held: move backwards.
        reverse: bool,
    },
    /// Activate the focused control / submit its form.
    Enter,
    /// Delete the char before the caret.
    Backspace,
    /// Delete the char at the caret.
    Delete,
    /// Caret left / previous select option is `ArrowUp`.
    ArrowLeft,
    /// Caret right.
    ArrowRight,
    /// Previous select option (selects only).
    ArrowUp,
    /// Next select option (selects only).
    ArrowDown,
    /// Caret to the start of the value.
    Home,
    /// Caret to the end of the value.
    End,
    /// Space: toggles checkboxes/radios, activates buttons.
    Space,
    /// Leave the field (Escape in the window).
    Blur,
}

/// A prepared window form submission (M3-55): resolved by
/// the renderer from live field state (its `form-action`
/// verdicts already applied), checked by the browser
/// (scheme, initiator, trusted hosts) before any fetch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowSubmitPlan {
    /// `"get"` or `"post"` (lowercase).
    pub method: String,
    /// Resolved absolute submission URL (query not yet
    /// applied for GET).
    pub url: String,
    /// Form-encoded successful-control fields.
    pub body: String,
    /// Submitting document URL (for POST policy context in
    /// the destination renderer; round 2).
    pub source_url: String,
    /// Submitting document's CSP header values.
    pub csp_policies: Vec<String>,
    /// Submitting document's Referrer-Policy, if any.
    pub referrer_policy: Option<String>,
}

/// One agent/MCP tool effect over a renderer's parsed DOM
/// (M3-27). Selector strings use the bridge's documented
/// subset (`tag`, `#id`, `.class`); the renderer resolves
/// them against its own DOM.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum AgentAction {
    /// Text outline of the page (`max_chars` cap applied
    /// renderer-side).
    Snapshot {
        /// Character cap requested by the caller.
        max_chars: Option<usize>,
    },
    /// Structural page signals (form shapes and origin facts;
    /// never form values or page text).
    PageSignals,
    /// One attribute of the first selector match.
    Attribute {
        /// Selector in the documented subset.
        selector: String,
        /// Attribute name.
        name: String,
    },
    /// Click the first selector match.
    Click {
        /// Selector in the documented subset.
        selector: String,
    },
    /// Set the `value` of the first selector match.
    TypeText {
        /// Selector in the documented subset.
        selector: String,
        /// Text to type.
        text: String,
    },
    /// Resolve a form's submission plan (method, target URL,
    /// encoded fields) without fetching (M3-27 review round
    /// 1): GET submissions are then driven by the browser
    /// as real navigations so the broker navigation grant
    /// covers the fetch; POSTs go through `SubmitPost`.
    PrepareSubmit {
        /// Selector in the documented subset.
        selector: String,
    },
    /// POST a prepared form body to `url` in the renderer
    /// and adopt the response as the current page.
    SubmitPost {
        /// Submission target URL.
        url: String,
        /// Form-encoded body.
        body: String,
    },
    /// Report the last failed navigation's typed error
    /// (M3-27 review round 1), if any: a bare
    /// `NavigateComplete` carries no failure detail, so the
    /// browser asks after an unsuccessful navigation drive.
    LastNavigationError,
    /// Report the current page's HTTP status in the outcome's
    /// `message` (M3-59): a server's error page is a page like any
    /// other, so an agent has to be told that it is one.
    PageStatus,
}

/// The outcome of one [`AgentAction`] (M3-27). Exactly the
/// fields the action produces are `Some`; `message` always
/// carries the tool-result text (or, with `error`, the
/// failure detail reconstructed browser-side).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentOutcome {
    /// Tool-result message (mirrors the in-process session's
    /// wording).
    pub message: String,
    /// Failure, when the action did not run to completion.
    pub error: Option<AgentError>,
    /// Snapshot text (`Snapshot` actions).
    pub snapshot: Option<String>,
    /// Structural signals (`PageSignals` actions).
    pub signals: Option<AgentPageSignals>,
    /// Attribute value (`Attribute` actions): outer `None`
    /// when the action is not an attribute read, inner
    /// `None` when the attribute is absent.
    pub attribute: Option<Option<String>>,
    /// Page URL after the action (`SubmitForm` only).
    pub page_url: Option<String>,
    /// URL the action navigated/submitted to, before any
    /// redirects (`SubmitForm` only).
    pub requested_url: Option<String>,
    /// Document title after the action (`SubmitForm` only).
    pub title: Option<String>,
    /// Submission method (`post`/`get`) from a
    /// `PrepareSubmit` plan.
    pub submit_method: Option<String>,
    /// Submission target URL from a `PrepareSubmit` plan
    /// (query appended browser-side for GET).
    pub submit_url: Option<String>,
    /// Form-encoded fields from a `PrepareSubmit` plan.
    pub submit_body: Option<String>,
}

/// A typed agent-action failure (M3-27), reconstructed into
/// the bridge's session-error variants in the browser
/// process so tool-error text matches the pre-renderer
/// session exactly.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentError {
    /// Which session-error variant this was.
    pub kind: AgentErrorKind,
    /// HTTP status (`BadStatus` only; 0 otherwise).
    pub status: u16,
    /// URL the failure concerns (`BadStatus`/`Parse`/`Download`), or
    /// the host that failed (`Load`).
    pub url: String,
    /// Variant payload: network/parse detail, selector text
    /// (`NoMatch`), the bad-selector payload, or the server's file
    /// name (`Download`; empty when it gave none).
    pub detail: String,
}

/// Why no response came back for a page (M3-59). Carried from the
/// network layer to the browser, which words it for the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LoadFailure {
    /// The host name has no address, or could not be looked up.
    NameNotFound,
    /// The host refused the connection.
    Refused,
    /// No answer in time.
    TimedOut,
    /// No route to the host.
    Unreachable,
    /// Spiral's own policy refused the connection.
    Blocked,
    /// The site kept redirecting.
    TooManyRedirects,
    /// The certificate has expired, this many whole days ago when
    /// known.
    CertificateExpired {
        /// Days since it expired.
        days: Option<u64>,
    },
    /// The certificate is not valid yet.
    CertificateNotYetValid,
    /// The certificate belongs to another site.
    CertificateWrongHost,
    /// Nobody Spiral trusts issued the certificate.
    CertificateUntrusted,
    /// The certificate is wrong in some other way.
    CertificateInvalid,
    /// The secure connection could not be set up.
    SecureConnection,
    /// The connection broke before the page arrived.
    Interrupted,
}

/// Session-error kinds that can cross the IPC boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AgentErrorKind {
    /// Transport/network failure.
    Network,
    /// The server never delivered a page, for a known reason.
    Load(LoadFailure),
    /// The response is a file, not something to show. Only a report:
    /// the browser decides whether to save it, and where.
    Download,
    /// Non-2xx response with nothing to show.
    BadStatus,
    /// Page parse failure.
    Parse,
    /// No page loaded in the session.
    NoPage,
    /// Selector matched nothing.
    NoMatch,
    /// Unsupported selector or tool-parameter shape.
    BadSelector,
}

/// Wire mirror of one form's structural signal (M3-27):
/// host and shape facts only, never values.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentFormSignal {
    /// Host the form action resolves to.
    pub action_host: String,
    /// A password field is present.
    pub has_password_field: bool,
    /// A payment-shaped field is present.
    pub has_payment_field: bool,
    /// Input/textarea/select count.
    pub field_count: u32,
    /// The form method is POST.
    pub method_post: bool,
}

/// Wire mirror of the structural page signals (M3-27). The
/// remaining agent-side facts (certificate state, domain
/// age) are derived browser-side from `origin_https`
/// exactly as the in-process extractor derived them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentPageSignals {
    /// Page origin host (no path, query or fragment).
    pub origin_host: String,
    /// The origin is served over TLS.
    pub origin_https: bool,
    /// Forms on the page, in document order.
    pub forms: Vec<AgentFormSignal>,
    /// Redirects observed to reach this page (lower bound).
    pub redirect_chain_len: u32,
}

/// DOM manipulation operations.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum DomOp {
    AppendChild,
    RemoveChild,
    InsertBefore,
    SetAttribute { name: String, value: String },
    RemoveAttribute { name: String },
    SetTextContent { text: String },
}

/// Input events.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum InputEvent {
    MouseDown { x: f32, y: f32, button: MouseButton },
    MouseUp { x: f32, y: f32, button: MouseButton },
    MouseMove { x: f32, y: f32 },
    KeyDown { key: String, modifiers: u32 },
    KeyUp { key: String, modifiers: u32 },
    Scroll { delta_x: f32, delta_y: f32 },
}

/// Mouse buttons.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MouseButton {
    Left,
    Right,
    Middle,
}

/// Log levels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LogLevel {
    Error,
    Warn,
    Info,
    Debug,
    Trace,
}

/// Unified error type.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("IPC error: {0}")]
    Ipc(String),

    #[error("Parse error: {0}")]
    Parse(String),

    #[error("Layout error: {0}")]
    Layout(String),

    #[error("Render error: {0}")]
    Render(String),

    #[error("DOM error: {0}")]
    Dom(String),

    #[error("Network error: {0}")]
    Network(String),

    /// A network failure whose reason is known (M3-59).
    #[error("Network error: {detail}")]
    Load {
        /// What went wrong.
        cause: LoadFailure,
        /// The host it went wrong with.
        host: String,
        /// Technical detail, for logs.
        detail: String,
    },

    #[error("JavaScript error: {0}")]
    JavaScript(String),

    #[error("Sandbox error: {0}")]
    Sandbox(String),

    #[error("Configuration error: {0}")]
    Config(String),

    #[error("Cryptographic error: {0}")]
    Crypto(String),

    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),

    #[error("Serialization error: {0}")]
    Serialization(String),
}

pub type Result<T> = std::result::Result<T, Error>;

// ---------------------------------------------------------------------------
// Filter hook — the network-layer decision engine interface.
//
// **ADR 0005 (2026-06-16).** These types live in `spiral-core` (not
// `spiral-filter`) because they are the *contract* between the
// network layer and the policy engine, not the *implementation*.
// `spiral-filter::Filter` implements `FilterHook`; `spiral-network::Client`
// takes `Box<dyn FilterHook>`. The dep arrow is `filter → core ← network`,
// which respects the "down-only" rule in `.spiral/rules/architecture.md`.
//
// The trait is **object-safe** (no `async fn`, no associated types with
// generics, no `Self` in return position) so call sites can hold an
// `Option<Box<dyn FilterHook>>`. This is the inverse of the
// `spiral_net::Resolver` convention (ADR 0004) — URL inspection is
// sync, so `dyn` is the right tool here.
// ---------------------------------------------------------------------------

/// First/third-party classification of an outgoing network request.
///
/// The party is determined by the caller (the document origin is the
/// reference); the filter does not need to re-classify.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Party {
    /// Either first- or third-party. Used when the caller has not
    /// classified the request.
    Any,
    /// Same origin as the document.
    First,
    /// Different origin from the document.
    Third,
}

/// A decision returned by [`FilterHook::should_block`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    /// The request should be allowed.
    Allow,
    /// The request should be blocked.
    Block {
        /// The rule ID that triggered the block. Opaque to the network
        /// layer; just a stable identifier for logs.
        rule_id: u64,
        /// A human-readable reason (for logs).
        reason: String,
    },
}

impl Decision {
    /// True if the decision is `Allow`.
    #[must_use]
    pub fn is_allowed(&self) -> bool {
        matches!(self, Decision::Allow)
    }

    /// True if the decision is `Block`.
    #[must_use]
    pub fn is_blocked(&self) -> bool {
        matches!(self, Decision::Block { .. })
    }
}

/// The trait that the network layer calls per outgoing request.
///
/// Object-safe: any consumer can hold `Box<dyn FilterHook>` or
/// `Option<Box<dyn FilterHook>>`. The default implementer is
/// `spiral_filter::Filter` (see ADR 0005).
pub trait FilterHook: Send + Sync {
    /// Should this URL be allowed or blocked?
    ///
    /// `url` is the full URL string (the trait does not depend on the
    /// `url` crate to keep `spiral-filter` self-contained). `party` is
    /// the first/third-party classification the caller has already
    /// determined — the filter does not need to re-classify.
    fn should_block(&self, url: &str, party: Party) -> Decision;

    /// A short, human-readable identifier for the policy in effect.
    /// Used for logging.
    fn policy_name(&self) -> &str;
}

// ---------------------------------------------------------------------------
// Network contracts — the resolver trait and the HTTP response value.
//
// **ADR 0010 (2026-12-18, M2-01).** These contracts live in
// `spiral-core` for the same reason `FilterHook` does (ADR 0005):
// they are the shared boundary between the network layer's crates
// rather than one crate's implementation. `spiral-net`'s
// `DnsResolver` implements `Resolver`; `spiral-network`'s
// `Client<R: Resolver>` consumes any implementer and returns
// `HttpResponse` to its callers (the browser slice reads its
// `status`/`body` fields). The trait keeps ADR 0004's shape
// (native `async fn`, generic-bound consumers, `Vec<IpAddr>` at
// the boundary); only its home moved, from `spiral-net` to here.
// ---------------------------------------------------------------------------

/// DNS resolution contract between resolver implementers and the
/// HTTP client.
///
/// Object-safety note (ADR 0004): the native `async fn` form
/// returns `impl Future + Send` and is **not dyn-compatible**, so
/// consumers take the resolver by generic bound
/// (`Client<R: Resolver>`) rather than `Box<dyn Resolver>`. That
/// keeps the workspace off the `async-trait` crate.
pub trait Resolver: Send + Sync {
    /// Resolve a domain name to a list of IP addresses.
    ///
    /// # Errors
    ///
    /// - [`Error::Network`] if the implementer is not
    ///   initialised, or if the underlying resolution
    ///   fails.
    fn resolve(
        &self,
        domain: &str,
    ) -> impl std::future::Future<Output = Result<Vec<IpAddr>>> + Send;
}

/// HTTP response value returned by the network client.
///
/// The body is `Vec<u8>` rather than `String` so binary responses
/// (images, fonts, gzipped HTML) round-trip without a lossy decode.
/// Decoding to `String` / structured types is the caller's job.
pub struct HttpResponse {
    /// HTTP status code (e.g. 200, 404, 500).
    pub status: u16,
    /// Response headers (lowercased key → value).
    pub headers: HashMap<String, String>,
    /// Response body bytes.
    pub body: Vec<u8>,
    /// URL of the final response after redirects (M3-90):
    /// the canonical URL actually answered. Empty for
    /// synthesised responses (`ok`/`with_status`); the
    /// dialling client always fills it in.
    pub final_url: String,
}

impl HttpResponse {
    /// Construct an empty 200 OK response.
    ///
    /// Retained as a value constructor for tests and callers that
    /// synthesise responses; the dialling path never fabricates one.
    #[must_use]
    pub fn ok() -> Self {
        Self {
            status: 200,
            headers: HashMap::new(),
            body: Vec::new(),
            final_url: String::new(),
        }
    }

    /// Construct a response with the given status and an empty body.
    #[must_use]
    pub fn with_status(status: u16) -> Self {
        Self {
            status,
            headers: HashMap::new(),
            body: Vec::new(),
            final_url: String::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    // ---------- Task 1.2: BrowserConfig ----------

    #[test]
    fn browser_config_default_matches_spec() {
        let config = BrowserConfig::default();
        assert_eq!(config.homepage, "about:blank");
        assert_eq!(config.proxy, None);
        assert_eq!(config.font_size, 16.0);
        assert_eq!(config.accent_color, AccentColor::Indigo);
        assert!(config.dark_mode);
        assert_eq!(config.tab_position, TabPosition::Left);
        assert!(config.auto_hide_chrome);
        assert!(config.sandbox_renderer);
    }

    #[test]
    fn broker_messages_round_trip() {
        let request = BrokerRequest::Connect {
            id: 7,
            tab_id: TabId(3),
            host: "example.com".to_string(),
            port: 443,
            scheme: "https".to_string(),
            purpose: BrokerPurpose::Navigation,
        };
        let bytes = postcard::to_allocvec(&request).unwrap();
        assert_eq!(
            postcard::from_bytes::<BrokerRequest>(&bytes).unwrap(),
            request
        );
        let reply = BrokerReply::Failed {
            id: 7,
            kind: BrokerFailure::Denied,
            message: "no navigation in flight".to_string(),
        };
        let bytes = postcard::to_allocvec(&reply).unwrap();
        assert_eq!(postcard::from_bytes::<BrokerReply>(&bytes).unwrap(), reply);
    }

    #[test]
    fn browser_config_postcard_round_trip() {
        let config = BrowserConfig {
            homepage: "https://spiral-browser.example".to_string(),
            proxy: Some("socks5://127.0.0.1:9050".to_string()),
            font_size: 18.5,
            accent_color: AccentColor::Emerald,
            dark_mode: false,
            tab_position: TabPosition::Top,
            auto_hide_chrome: false,
            sandbox_renderer: false,
        };

        let bytes = postcard::to_allocvec(&config).expect("serialise");
        let decoded: BrowserConfig = postcard::from_bytes(&bytes).expect("deserialise");

        assert_eq!(decoded.homepage, config.homepage);
        assert_eq!(decoded.proxy, config.proxy);
        assert_eq!(decoded.font_size, config.font_size);
        assert_eq!(decoded.accent_color, config.accent_color);
        assert_eq!(decoded.dark_mode, config.dark_mode);
        assert_eq!(decoded.tab_position, config.tab_position);
        assert_eq!(decoded.auto_hide_chrome, config.auto_hide_chrome);
        assert_eq!(decoded.sandbox_renderer, config.sandbox_renderer);
    }

    #[test]
    fn browser_config_clone_preserves_equality() {
        let original = BrowserConfig::default();
        let cloned = original.clone();
        let lhs = postcard::to_allocvec(&original).unwrap();
        let rhs = postcard::to_allocvec(&cloned).unwrap();
        assert_eq!(lhs, rhs);
    }

    // ---------- Task 1.3: TabId ----------

    #[test]
    fn tab_id_equality_and_hash() {
        let a = TabId(42);
        let b = TabId(42);
        let c = TabId(43);
        assert_eq!(a, b);
        assert_ne!(a, c);

        let mut set: HashSet<TabId> = HashSet::new();
        set.insert(a);
        set.insert(b);
        set.insert(c);
        assert_eq!(set.len(), 2);
        assert!(set.contains(&a));
    }

    #[test]
    fn tab_id_display_and_debug() {
        let id = TabId(7);
        assert_eq!(format!("{id}"), "7");
        assert_eq!(format!("{id:?}"), "TabId(7)");
    }

    #[test]
    fn render_node_id_equality_and_hash() {
        let a = RenderNodeId(1);
        let b = RenderNodeId(1);
        assert_eq!(a, b);
        let mut set: HashSet<RenderNodeId> = HashSet::new();
        set.insert(a);
        set.insert(b);
        assert_eq!(set.len(), 1);
    }

    // ---------- Task 1.4: IPCMessage ----------

    fn round_trip(msg: &IPCMessage) -> IPCMessage {
        let bytes = postcard::to_allocvec(msg).expect("serialise");
        postcard::from_bytes(&bytes).expect("deserialise")
    }

    #[test]
    fn ipc_navigate_round_trip() {
        let msg = IPCMessage::BrowserToRenderer(BrowserToRenderer::Navigate {
            tab_id: TabId(1),
            url: "https://example.com".to_string(),
            initiator: None,
        });
        match round_trip(&msg) {
            IPCMessage::BrowserToRenderer(BrowserToRenderer::Navigate { url, .. }) => {
                assert_eq!(url, "https://example.com");
            }
            other => panic!("unexpected variant: {other:?}"),
        }
    }

    #[test]
    fn ipc_update_dom_round_trip() {
        let msg = IPCMessage::BrowserToRenderer(BrowserToRenderer::UpdateDOM {
            tab_id: TabId(1),
            node_id: 99,
            operations: vec![
                DomOp::AppendChild,
                DomOp::SetAttribute {
                    name: "class".to_string(),
                    value: "container".to_string(),
                },
                DomOp::SetTextContent {
                    text: "hello".to_string(),
                },
                DomOp::RemoveAttribute {
                    name: "id".to_string(),
                },
                DomOp::RemoveChild,
                DomOp::InsertBefore,
            ],
        });
        match round_trip(&msg) {
            IPCMessage::BrowserToRenderer(BrowserToRenderer::UpdateDOM {
                node_id,
                operations,
                ..
            }) => {
                assert_eq!(node_id, 99);
                assert_eq!(operations.len(), 6);
                assert!(matches!(operations[0], DomOp::AppendChild));
                assert!(matches!(operations[1], DomOp::SetAttribute { .. }));
                assert!(matches!(operations[2], DomOp::SetTextContent { .. }));
                assert!(matches!(operations[3], DomOp::RemoveAttribute { .. }));
                assert!(matches!(operations[4], DomOp::RemoveChild));
                assert!(matches!(operations[5], DomOp::InsertBefore));
            }
            other => panic!("unexpected variant: {other:?}"),
        }
    }

    #[test]
    fn ipc_resize_round_trip() {
        let msg = IPCMessage::BrowserToRenderer(BrowserToRenderer::Resize {
            tab_id: TabId(1),
            width: 1024.0,
            height: 768.5,
            scale: 2.0,
            respond: true,
        });
        match round_trip(&msg) {
            IPCMessage::BrowserToRenderer(BrowserToRenderer::Resize { width, height, .. }) => {
                assert_eq!(width, 1024.0);
                assert_eq!(height, 768.5);
            }
            other => panic!("unexpected variant: {other:?}"),
        }
    }

    #[test]
    fn ipc_pump_round_trip() {
        let msg = IPCMessage::BrowserToRenderer(BrowserToRenderer::Pump { tab_id: TabId(1) });
        match round_trip(&msg) {
            IPCMessage::BrowserToRenderer(BrowserToRenderer::Pump { tab_id }) => {
                assert_eq!(tab_id, TabId(1));
            }
            other => panic!("unexpected variant: {other:?}"),
        }
    }

    #[test]
    fn ipc_input_event_round_trip() {
        let msg = IPCMessage::BrowserToRenderer(BrowserToRenderer::InputEvent {
            tab_id: TabId(1),
            event: InputEvent::MouseDown {
                x: 10.0,
                y: 20.0,
                button: MouseButton::Left,
            },
        });
        match round_trip(&msg) {
            IPCMessage::BrowserToRenderer(BrowserToRenderer::InputEvent {
                event: InputEvent::MouseDown { x, y, button },
                ..
            }) => {
                assert_eq!(x, 10.0);
                assert_eq!(y, 20.0);
                assert_eq!(button, MouseButton::Left);
            }
            other => panic!("unexpected variant: {other:?}"),
        }
    }

    #[test]
    fn ipc_keyboard_input_event_round_trip() {
        let msg = IPCMessage::BrowserToRenderer(BrowserToRenderer::InputEvent {
            tab_id: TabId(1),
            event: InputEvent::KeyDown {
                key: "Enter".to_string(),
                modifiers: 0b1010,
            },
        });
        match round_trip(&msg) {
            IPCMessage::BrowserToRenderer(BrowserToRenderer::InputEvent {
                event: InputEvent::KeyDown { key, modifiers },
                ..
            }) => {
                assert_eq!(key, "Enter");
                assert_eq!(modifiers, 0b1010);
            }
            other => panic!("unexpected variant: {other:?}"),
        }
    }

    #[test]
    fn ipc_scroll_input_event_round_trip() {
        let msg = IPCMessage::BrowserToRenderer(BrowserToRenderer::InputEvent {
            tab_id: TabId(1),
            event: InputEvent::Scroll {
                delta_x: -5.0,
                delta_y: 12.5,
            },
        });
        match round_trip(&msg) {
            IPCMessage::BrowserToRenderer(BrowserToRenderer::InputEvent {
                event: InputEvent::Scroll { delta_x, delta_y },
                ..
            }) => {
                assert_eq!(delta_x, -5.0);
                assert_eq!(delta_y, 12.5);
            }
            other => panic!("unexpected variant: {other:?}"),
        }
    }

    #[test]
    fn ipc_reload_and_stop_round_trip() {
        for msg in [
            IPCMessage::BrowserToRenderer(BrowserToRenderer::Reload { tab_id: TabId(1) }),
            IPCMessage::BrowserToRenderer(BrowserToRenderer::Stop { tab_id: TabId(1) }),
        ] {
            match round_trip(&msg) {
                IPCMessage::BrowserToRenderer(BrowserToRenderer::Reload { .. }) => {}
                IPCMessage::BrowserToRenderer(BrowserToRenderer::Stop { .. }) => {}
                other => panic!("unexpected variant: {other:?}"),
            }
        }
    }

    #[test]
    fn ipc_renderer_to_browser_round_trip() {
        let messages = vec![
            IPCMessage::RendererToBrowser(RendererToBrowser::DOMLoaded {
                tab_id: TabId(1),
                title: "Example Domain".to_string(),
                url: "https://example.com".to_string(),
            }),
            IPCMessage::RendererToBrowser(RendererToBrowser::LoadProgress {
                tab_id: TabId(1),
                progress: 0.42,
            }),
            IPCMessage::RendererToBrowser(RendererToBrowser::NavigateComplete {
                tab_id: TabId(1),
                url: "https://example.com".to_string(),
                title: "Example Domain".to_string(),
            }),
            IPCMessage::RendererToBrowser(RendererToBrowser::Frame {
                tab_id: TabId(1),
                url: "https://example.com".to_string(),
                title: "Example Domain".to_string(),
                width: 2,
                height: 1,
                rgba: vec![255, 0, 0, 255, 0, 255, 0, 255],
                page_height: 768.0,
                scroll_y: 0.0,
            }),
            IPCMessage::RendererToBrowser(RendererToBrowser::RequestNavigate {
                tab_id: TabId(1),
                url: "https://rust-lang.org".to_string(),
            }),
            IPCMessage::RendererToBrowser(RendererToBrowser::ConsoleMessage {
                tab_id: TabId(1),
                level: LogLevel::Warn,
                text: "deprecated API".to_string(),
            }),
        ];

        for original in messages {
            let decoded = round_trip(&original);
            let original_bytes = postcard::to_allocvec(&original).unwrap();
            let decoded_bytes = postcard::to_allocvec(&decoded).unwrap();
            assert_eq!(
                original_bytes, decoded_bytes,
                "bytes diverged for {original:?}"
            );
        }
    }

    #[test]
    fn validate_frame_rgba_accepts_exact_payloads() {
        assert!(validate_frame_rgba(2, 1, &[0u8; 8]).is_ok());
        assert!(validate_frame_rgba(1024, 768, &vec![0u8; 1024 * 768 * 4]).is_ok());
    }

    #[test]
    fn validate_frame_rgba_refuses_hostile_headers() {
        // Zero and oversized dimensions.
        assert!(validate_frame_rgba(0, 1, &[]).is_err());
        assert!(validate_frame_rgba(1, 0, &[]).is_err());
        assert!(validate_frame_rgba(MAX_FRAME_DIMENSION + 1, 1, &[0u8; 4]).is_err());
        assert!(validate_frame_rgba(1, MAX_FRAME_DIMENSION + 1, &[0u8; 4]).is_err());
        // Payload length must match the declared dimensions exactly.
        assert!(validate_frame_rgba(2, 2, &[0u8; 15]).is_err());
        assert!(validate_frame_rgba(2, 2, &[0u8; 17]).is_err());
        // A payload over the byte cap is refused even when its
        // length matches dimensions the header claims.
        assert!(validate_frame_rgba(2048, 2048, &vec![0u8; MAX_FRAME_RGBA_LEN + 4]).is_err());
    }

    #[test]
    fn ipc_message_corrupt_payload_errors() {
        let bytes =
            postcard::to_allocvec(&IPCMessage::BrowserToRenderer(BrowserToRenderer::Reload {
                tab_id: TabId(1),
            }))
            .unwrap();
        let truncated = &bytes[..bytes.len() - 1];
        let result: std::result::Result<IPCMessage, _> = postcard::from_bytes(truncated);
        assert!(
            result.is_err(),
            "truncated payload must fail to deserialise"
        );
    }

    // ---------- Task 1.5: Error ----------

    #[test]
    fn error_io_from_conversion() {
        let io_err = std::io::Error::new(std::io::ErrorKind::NotFound, "missing file");
        let err: Error = io_err.into();
        match err {
            Error::Io(_) => {}
            other => panic!("expected Error::Io, got {other:?}"),
        }
        assert!(err.to_string().contains("missing file"));
    }

    #[test]
    fn error_variants_display_distinct_messages() {
        let variants = [
            Error::Ipc("ipc boom".to_string()),
            Error::Parse("parse boom".to_string()),
            Error::Layout("layout boom".to_string()),
            Error::Render("render boom".to_string()),
            Error::Network("network boom".to_string()),
            Error::JavaScript("js boom".to_string()),
            Error::Sandbox("sandbox boom".to_string()),
            Error::Config("config boom".to_string()),
            Error::Crypto("crypto boom".to_string()),
            Error::Serialization("ser boom".to_string()),
        ];

        let mut seen = HashSet::new();
        for variant in &variants {
            let msg = variant.to_string();
            assert!(msg.contains("boom"), "missing payload in {msg}");
            assert!(seen.insert(msg.clone()), "duplicate message {msg}");
        }
        assert_eq!(seen.len(), variants.len());
    }

    #[test]
    fn error_propagates_through_result() {
        fn producer() -> Result<u32> {
            Err(Error::Config("bad field".to_string()))
        }
        fn consumer() -> Result<u32> {
            let _v = producer()?;
            Ok(1)
        }
        match consumer() {
            Err(Error::Config(msg)) => assert_eq!(msg, "bad field"),
            other => panic!("expected Error::Config, got {other:?}"),
        }
    }

    // ---------- ADR 0010: network contracts ----------

    #[test]
    fn http_response_ok_has_status_200() {
        let r = HttpResponse::ok();
        assert_eq!(r.status, 200);
        assert!(r.headers.is_empty());
        assert!(r.body.is_empty());
    }

    #[test]
    fn http_response_with_status_sets_status() {
        let r = HttpResponse::with_status(404);
        assert_eq!(r.status, 404);
        assert!(r.headers.is_empty());
        assert!(r.body.is_empty());
    }

    #[test]
    fn resolver_trait_is_usable_by_generic_bound() {
        // A minimal in-test implementer proves the trait is
        // reachable and usable through the generic-bound pattern
        // `Client<R: Resolver>` consumers use; the real
        // implementer (`spiral-net`'s `DnsResolver`) is covered by
        // that crate's tests. `spiral-core` carries no tokio dep,
        // so the future is driven by a tiny local block-on
        // (the fixed resolver is ready on first poll).
        use std::future::Future;
        use std::pin::Pin;
        use std::task::{Context, Poll, Waker};

        struct FixedResolver(IpAddr);

        impl Resolver for FixedResolver {
            fn resolve(
                &self,
                _domain: &str,
            ) -> impl std::future::Future<Output = Result<Vec<IpAddr>>> + Send {
                let ip = self.0;
                async move { Ok(vec![ip]) }
            }
        }

        fn block_on<F: Future>(fut: F) -> F::Output {
            let waker = Waker::noop();
            let mut cx = Context::from_waker(waker);
            let mut fut: Pin<Box<F>> = Box::pin(fut);
            match fut.as_mut().poll(&mut cx) {
                Poll::Ready(value) => value,
                Poll::Pending => panic!("fixed resolver future must be ready immediately"),
            }
        }

        async fn call<R: Resolver>(r: &R, domain: &str) -> Result<Vec<IpAddr>> {
            r.resolve(domain).await
        }

        let ips = block_on(call(
            &FixedResolver(IpAddr::from([127, 0, 0, 1])),
            "example.com",
        ))
        .expect("fixed resolver resolves");
        assert_eq!(ips, vec![IpAddr::from([127, 0, 0, 1])]);
    }
}
