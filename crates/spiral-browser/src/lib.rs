//! Spiral Browser — Main Process
//!
//! Library entry point exposing the `BrowserShell` and the M1-03
//! vertical slice. The binary in `main.rs` is a thin wrapper that
//! initialises logging and runs the slice against a fixture URL.

pub mod agent;
pub mod bidi;
pub mod broker;
pub mod cookies;
pub mod display_list;
pub mod downloads;
mod error_page;
pub mod event_loop;
pub mod find;
pub mod local_network;
pub mod mcp;
pub mod renderer_host;
pub mod settings;
pub mod shell;
pub mod slice;
pub mod storage_ipc;
pub mod subresource;
pub mod tab;
pub mod theme;
pub mod update;
pub mod window;

pub use agent::{default_browser_tools, AgentRuntime, AgentRuntimeError, DEFAULT_ASK_BUDGET};
pub use bidi::BidiServer;
pub use display_list::{build_hello_display_list, HELLO_HEADLINE};
pub use downloads::{
    default_downloads_dir, suggested_filename, DownloadError, DownloadManager, DownloadRecord,
    DownloadResult, DownloadState,
};
pub use event_loop::{process_message, run_event_loop, ProcessOutcome};
pub use find::{find_in_dom, FindMatch, FindSession};
pub use mcp::{HttpListenConfig, McpBridge, McpHandler, McpSessionError, PageSession};
pub use renderer_host::{
    classify_url, site_key, EnsureOutcome, IsolationClass, RendererHost, HANDSHAKE_TIMEOUT,
    OUTBOUND_CAPACITY,
};
pub use settings::{
    bonsai_component_status, provider_picker, AgentSettingsView, BonsaiComponentStatus,
    ProviderPickerRow,
};
pub use shell::DEFAULT_RENDER_PATH;
pub use shell::{BrowserShell, RenderError, RenderResult};
pub use slice::DEFAULT_SLICE_RENDER_PATH;
pub use slice::{
    fetch_and_render, fetch_render_and_write, render_dom_frame, render_html, render_html_frame,
    slice_config, SliceError, SliceOutput, SliceResult,
};
pub use tab::{TabRegistry, TabState};
pub use theme::BrowserTheme;
pub use update::{
    configure_update_source, current_app_bundle, production_pinned_keys, startup_update_preflight,
    update_settings_view, CheckOutcome, PinnedKey, StartupOutcome, UpdateChecker, UpdateError,
    UpdateSettingsView, UpdateVersion,
};
pub use window::{
    fixture_by_name, render_fixture_frame, run_window, screenshot_png, ShellApp, WindowConfig,
    WindowError, WindowResult, FIXTURE_CORPUS,
};
