//! Spiral Browser — Main Process
//!
//! Binary entry point. Initialises logging, then processes the
//! command-line arguments:
//!
//! ```text
//! spiral-browser [--out <path>] [--url <url> | <url>]
//!                [--window [--fixture <alpha|beta>]]
//!                [--agent-settings]
//!                [--mcp-stdio | --mcp-http <port>]
//!                [--update-status | --update-configure <url> |
//!                 --update-check | --update-preflight]
//!                [--update-dir <path>]
//! ```
//!
//! With a fixture URL (default `http://127.0.0.1:8123/`), the binary
//! fetches it through the default filter policy, parses it, lays it
//! out, paints it and writes the PNG to the output path (default
//! `target/m1-03-slice.png`). This is the M1-03 vertical slice — the
//! first honest end-to-end path.
//!
//! `--hello` renders the Phase 1 hello-world frame instead. It is an
//! explicit non-default mode kept for the shell's unit tests; the
//! slice render path never uses it.
//!
//! `--window` (M3-01) opens the winit shell presenting a named
//! fixture corpus page (`--fixture alpha|beta`, default `alpha`)
//! or `--url <url>` through the same pipeline as the PNG slice.
//! M3-02 adds browsing plumbing inside the shell: Cmd/Ctrl+L
//! URL bar, Cmd/Ctrl+F find-in-page, Cmd/Ctrl+D download of the
//! current page, and profile history under `--history-dir`
//! (`--ephemeral` keeps it in memory only). Cmd/Ctrl+P opens the
//! saved site-permissions view (M3-36): every saved Local Network
//! Access answer listed, Space flips the selected one, Delete
//! resets it so the next connect asks again.
//!
//! `--agent-settings` prints the agent settings surface data
//! (models.dev provider picker over the bundled snapshot) and
//! exits — the same view the windowed settings surface renders.
//!
//! The agent (MCP) server is off by default and started by an
//! explicit option (M3-61, ADR 0053): `--mcp-stdio` serves
//! newline-delimited JSON-RPC on standard input/output, and
//! `--mcp-http <port>` serves Streamable HTTP on loopback with
//! the per-launch bearer token printed once to stderr (port 0
//! binds an ephemeral port). With `--window` the server runs
//! beside the window: the status strip says so, offers Stop MCP,
//! and approval prompts appear over the page for the person at
//! the browser to answer. Headless, nobody can answer, so Asks
//! are refused fail-closed. `--history-dir` supplies the profile
//! (`agent-server.json` settings and the persistent ledger).
//!
//! The update modes (M3-31, ADR 0051) are the settings surface
//! for auto-update: `--update-status` prints the persisted
//! source/outcome state, `--update-configure <url>` records the
//! user-chosen manifest source (updates are off until then),
//! and `--update-check` runs one confined, signature-verifying
//! check and stages any verified update. `--update-preflight`
//! runs the same startup preflight `--window` runs first —
//! apply a staged bundle, or keep / roll back the build applied
//! on the previous launch — without opening a window. The
//! update directory is `--update-dir`, else
//! `<history-dir>/updates` when a profile directory is given;
//! with neither, updates stay inert rather than falling back
//! to the working directory.

use std::path::{Path, PathBuf};

use spiral_browser::mcp::{AgentRendererConfig, McpServerConfig, McpTransport, RunningMcpServer};
use spiral_browser::settings::{agent_ledger_location, AgentServerSettings};
use spiral_browser::{
    configure_update_source, fetch_render_and_write, fixture_by_name, production_pinned_keys,
    provider_picker, run_window, startup_update_preflight, update_settings_view, BrowserShell,
    CheckOutcome, SliceError, StartupOutcome, UpdateChecker, UpdateVersion, WindowConfig,
    DEFAULT_RENDER_PATH, DEFAULT_SLICE_RENDER_PATH, FIXTURE_CORPUS, HELLO_HEADLINE,
};
use spiral_core::BrowserConfig;

/// Synchronous entry point (M3-02): window mode runs the
/// winit loop on this thread and the shell `block_on`s its
/// own fetches, so window mode must never start inside a
/// tokio runtime (nested `block_on` panics). The headless
/// modes build their runtime explicitly at the end.
fn main() -> Result<(), Box<dyn std::error::Error>> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();

    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut url: Option<String> = None;
    let mut out: Option<PathBuf> = None;
    let mut hello = false;
    let mut window = false;
    let mut agent_settings = false;
    let mut fixture_name: Option<String> = None;
    let mut history_dir: Option<PathBuf> = None;
    let mut downloads_dir: Option<PathBuf> = None;
    let mut ephemeral = false;
    let mut update_dir: Option<PathBuf> = None;
    let mut update_status = false;
    let mut update_configure: Option<String> = None;
    let mut update_check = false;
    let mut update_preflight = false;
    let mut mcp_stdio = false;
    let mut mcp_http: Option<u16> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--hello" => hello = true,
            "--window" => window = true,
            "--agent-settings" => agent_settings = true,
            "--mcp-stdio" => mcp_stdio = true,
            "--mcp-http" => {
                i += 1;
                if i >= args.len() {
                    return Err("--mcp-http requires a port (0 for ephemeral)".into());
                }
                let port: u16 = args[i]
                    .parse()
                    .map_err(|_| format!("--mcp-http needs a port 0..=65535, got {:?}", args[i]))?;
                mcp_http = Some(port);
            }
            "--fixture" => {
                i += 1;
                if i >= args.len() {
                    return Err("--fixture requires a corpus name".into());
                }
                fixture_name = Some(args[i].clone());
            }
            "--history-dir" => {
                i += 1;
                if i >= args.len() {
                    return Err("--history-dir requires a path".into());
                }
                history_dir = Some(PathBuf::from(&args[i]));
            }
            "--downloads-dir" => {
                i += 1;
                if i >= args.len() {
                    return Err("--downloads-dir requires a path".into());
                }
                downloads_dir = Some(PathBuf::from(&args[i]));
            }
            "--ephemeral" => ephemeral = true,
            "--update-status" => update_status = true,
            "--update-check" => update_check = true,
            "--update-preflight" => update_preflight = true,
            "--update-configure" => {
                i += 1;
                if i >= args.len() {
                    return Err("--update-configure requires a URL".into());
                }
                update_configure = Some(args[i].clone());
            }
            "--update-dir" => {
                i += 1;
                if i >= args.len() {
                    return Err("--update-dir requires a path".into());
                }
                update_dir = Some(PathBuf::from(&args[i]));
            }
            "--out" => {
                i += 1;
                if i >= args.len() {
                    return Err("--out requires a path".into());
                }
                out = Some(PathBuf::from(&args[i]));
            }
            "--url" => {
                i += 1;
                if i >= args.len() {
                    return Err("--url requires a value".into());
                }
                url = Some(args[i].clone());
            }
            other if other.starts_with("--") => {
                return Err(format!("unknown flag: {other}").into());
            }
            other => url = Some(other.to_string()),
        }
        i += 1;
    }

    let mcp_transport = match (mcp_stdio, mcp_http) {
        (true, Some(_)) => {
            return Err("--mcp-stdio and --mcp-http cannot be combined".into());
        }
        (true, None) => Some(McpTransport::Stdio),
        (false, Some(port)) => Some(McpTransport::LoopbackHttp { port }),
        (false, None) => None,
    };
    if mcp_transport.is_some()
        && (hello
            || agent_settings
            || update_status
            || update_configure.is_some()
            || update_check
            || update_preflight)
    {
        return Err("--mcp-stdio/--mcp-http run on their own (optionally with --window)".into());
    }

    if agent_settings {
        // Offline by design: the bundled snapshot picker view.
        // A live refresh outcome feeds the same view in the
        // windowed settings surface.
        let catalogue = spiral_agent::bundled_catalogue()
            .map_err(|err| -> Box<dyn std::error::Error> { Box::new(err) })?;
        let outcome = spiral_agent::RefreshOutcome {
            catalogue,
            source: spiral_agent::CatalogueSource::Bundled,
            refresh_error: None,
        };
        let view = provider_picker(&outcome);
        println!(
            "agent settings — {} picker rows (source: {:?})",
            view.rows.len(),
            view.source
        );
        if let Some(refresh_error) = &view.refresh_error {
            println!("refresh_error: {refresh_error}");
        }
        return Ok(());
    }

    // Update modes (M3-31): the settings surface and the
    // explicit check. Window mode below runs the same state
    // through the startup preflight before opening.
    let resolved_update_dir = resolve_update_dir(update_dir.clone(), history_dir.as_deref());
    if update_status {
        let installed = installed_version()?;
        match &resolved_update_dir {
            None => {
                println!("updates: off (no update directory; pass --update-dir or --history-dir)")
            }
            Some(dir) => {
                let view = update_settings_view(dir, &installed);
                println!("installed: {}", view.installed_version);
                match &view.source_url {
                    Some(source) => println!("update source: {source}"),
                    None => println!("update source: not configured (updates off)"),
                }
                if let Some(staged) = &view.staged_version {
                    println!("staged: {staged} (applies on next launch)");
                }
                if let Some(pending) = &view.pending_version {
                    println!("pending first-launch check: {pending}");
                }
                if let Some(outcome) = &view.last_outcome {
                    println!("last outcome: {outcome}");
                }
                if let Some(state_error) = &view.state_error {
                    println!("update state error: {state_error}");
                }
            }
        }
        return Ok(());
    }
    if let Some(source) = &update_configure {
        let dir = resolved_update_dir
            .as_deref()
            .ok_or("--update-configure needs --update-dir or --history-dir")?;
        let canonical = configure_update_source(dir, source)
            .map_err(|err| -> Box<dyn std::error::Error> { Box::new(err) })?;
        println!("update source configured: {canonical}");
        return Ok(());
    }
    if update_check {
        let dir =
            resolved_update_dir.ok_or("--update-check needs --update-dir or --history-dir")?;
        let installed = installed_version()?;
        let now_unix = now_unix()?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let outcome = runtime.block_on(async move {
            let mut checker = UpdateChecker::new(&dir, installed)?;
            checker.check_and_stage(now_unix).await
        });
        let outcome = outcome.map_err(|err| -> Box<dyn std::error::Error> { Box::new(err) })?;
        match &outcome {
            CheckOutcome::Staged {
                version,
                bundle_path,
            } => println!(
                "update {version} staged at {} (applies on next launch)",
                bundle_path.display()
            ),
            CheckOutcome::AlreadyStaged {
                version,
                bundle_path,
            } => println!(
                "update {version} already staged at {}",
                bundle_path.display()
            ),
            CheckOutcome::UpToDate { version } => println!("up to date ({version})"),
        }
        return Ok(());
    }
    if update_preflight {
        let dir =
            resolved_update_dir.ok_or("--update-preflight needs --update-dir or --history-dir")?;
        let installed = installed_version()?;
        let exe = std::env::current_exe()?;
        let keys = production_pinned_keys()
            .map_err(|err| -> Box<dyn std::error::Error> { Box::new(err) })?;
        match startup_update_preflight(&dir, &exe, &installed, &keys, now_unix()?) {
            Ok(StartupOutcome::Applied { version }) => {
                println!("update {version} applied; it will be checked on the next launch")
            }
            Ok(StartupOutcome::Committed { version }) => {
                println!("update {version} passed its first-launch self-check")
            }
            Ok(StartupOutcome::RolledBack { version, reason }) => {
                return Err(format!(
                    "update {version} failed its first-launch self-check \
                     ({reason}); the previous build has been restored — \
                     relaunch Spiral"
                )
                .into());
            }
            Ok(StartupOutcome::NoPending) => println!("updates: nothing staged or pending"),
            Ok(StartupOutcome::SkippedNotABundle) => {
                println!("updates: staged build stays staged (not running from a bundle)")
            }
            Err(err) => {
                return Err(Box::new(err));
            }
        }
        return Ok(());
    }

    let mcp_config = match mcp_transport {
        Some(transport) => Some(build_mcp_config(
            transport,
            history_dir.as_deref(),
            ephemeral,
            window,
        )?),
        None => None,
    };

    if !window {
        if let Some(config) = mcp_config.clone() {
            let mut server = RunningMcpServer::start(config)
                .map_err(|err| -> Box<dyn std::error::Error> { Box::new(err) })?;
            log::info!("MCP server started");
            server.wait();
            return Ok(());
        }
    }

    if window {
        // winit owns the main thread and blocks; no async work
        // happens before this point in window mode.
        let name = fixture_name.as_deref().unwrap_or("alpha");
        let fixture = fixture_by_name(name).ok_or_else(|| {
            let known: Vec<&str> = FIXTURE_CORPUS.iter().map(|page| page.name).collect();
            format!("unknown fixture {name:?} (corpus: {})", known.join(", "))
        })?;
        // M3-31 startup preflight (ADR 0051): apply a staged
        // bundle, or settle the previous launch's first-launch
        // check, before the window opens. A rollback aborts the
        // launch (the running binary is the build that failed);
        // any other preflight failure is logged loudly and the
        // launch continues on the installed build.
        if let Some(dir) = resolve_update_dir(update_dir.clone(), history_dir.as_deref()) {
            let preflight = (|| -> Result<StartupOutcome, Box<dyn std::error::Error>> {
                let exe = std::env::current_exe()?;
                let installed = installed_version()?;
                let keys = production_pinned_keys()
                    .map_err(|err| -> Box<dyn std::error::Error> { Box::new(err) })?;
                Ok(startup_update_preflight(
                    &dir,
                    &exe,
                    &installed,
                    &keys,
                    now_unix()?,
                )?)
            })();
            match preflight {
                Ok(StartupOutcome::RolledBack { version, reason }) => {
                    return Err(format!(
                        "update {version} failed its first-launch self-check \
                         ({reason}); the previous build has been restored — \
                         relaunch Spiral"
                    )
                    .into());
                }
                Ok(StartupOutcome::Applied { version }) => {
                    println!("update {version} applied; it will be checked on the next launch")
                }
                Ok(StartupOutcome::Committed { version }) => {
                    println!("update {version} passed its first-launch self-check")
                }
                Ok(StartupOutcome::NoPending | StartupOutcome::SkippedNotABundle) => {}
                Err(err) => {
                    log::warn!("update startup preflight failed (launch continuing): {err}")
                }
            }
        }
        let config = WindowConfig {
            url: url.clone(),
            history_dir,
            downloads_dir,
            ephemeral,
            mcp: mcp_config,
            ..WindowConfig::default()
        };
        run_window(config, fixture)
            .map_err(|err| -> Box<dyn std::error::Error> { Box::new(err) })?;
        return Ok(());
    }

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(run_headless(hello, url, out))
}

/// The installed build's version, from the package version
/// (the workspace version all Spiral crates share).
fn installed_version() -> Result<UpdateVersion, Box<dyn std::error::Error>> {
    UpdateVersion::parse(env!("CARGO_PKG_VERSION"))
        .map_err(|err| -> Box<dyn std::error::Error> { Box::new(err) })
}

/// Seconds since the Unix epoch, for manifest expiry checks.
fn now_unix() -> Result<u64, Box<dyn std::error::Error>> {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .map_err(|err| -> Box<dyn std::error::Error> {
            format!("system clock is before the epoch: {err}").into()
        })
}

/// The update directory: `--update-dir` when given, else
/// `<history-dir>/updates` inside the profile. `None` keeps
/// updates inert — never the working directory.
fn resolve_update_dir(flag: Option<PathBuf>, history_dir: Option<&Path>) -> Option<PathBuf> {
    flag.or_else(|| history_dir.map(|dir| dir.join("updates")))
}

/// Build the browser-owned MCP server configuration (M3-61):
/// profile settings (mode, enrolled origins), ledger location,
/// confined renderer session, and whether an operator can answer
/// approval prompts (only when a window is open).
fn build_mcp_config(
    transport: McpTransport,
    history_dir: Option<&Path>,
    ephemeral: bool,
    operator_available: bool,
) -> Result<McpServerConfig, Box<dyn std::error::Error>> {
    let profile_dir = if ephemeral { None } else { history_dir };
    let settings = AgentServerSettings::load(profile_dir)?;
    let (ledger_path, remove_ledger_on_stop) = agent_ledger_location(profile_dir, ephemeral);
    Ok(McpServerConfig {
        transport,
        mode: settings.mode,
        trusted_origins: settings.trusted_origins,
        ledger_path,
        renderer: AgentRendererConfig::production(profile_dir.map(Path::to_path_buf)),
        operator_available,
        remove_ledger_on_stop,
    })
}

async fn run_headless(
    hello: bool,
    url: Option<String>,
    out: Option<PathBuf>,
) -> Result<(), Box<dyn std::error::Error>> {
    // The IPC `UnixListener` server arrives with the windowed shell
    // (M3); the slice is headless by design.
    if hello {
        let config = BrowserConfig::default();
        let mut shell = BrowserShell::new(config);
        shell.init();
        let out_path = out.unwrap_or_else(|| PathBuf::from(DEFAULT_RENDER_PATH));
        shell.render_active_tab_to(&out_path)?;
        let tab = shell.registry().active().expect("homepage tab always open");
        println!(
            "Spiral Browser (hello mode) — rendered \"{HELLO_HEADLINE}\" for tab {} ({}) at {}",
            tab.id,
            tab.url,
            out_path.display()
        );
        return Ok(());
    }

    let url = url.unwrap_or_else(|| "http://127.0.0.1:8123/".to_string());
    let out_path = out.unwrap_or_else(|| PathBuf::from(DEFAULT_SLICE_RENDER_PATH));
    let written: std::result::Result<_, SliceError> = fetch_render_and_write(&url, &out_path).await;
    let written = written.map_err(|e: SliceError| -> Box<dyn std::error::Error> { Box::new(e) })?;
    println!(
        "Spiral Browser slice — fetched {url} and rendered PNG to {}",
        written.display()
    );
    Ok(())
}
