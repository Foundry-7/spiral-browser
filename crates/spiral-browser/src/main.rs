//! Spiral Browser — Main Process
//!
//! Binary entry point. Initialises logging, then processes the
//! command-line arguments:
//!
//! ```text
//! spiral-browser [--out <path>] [--url <url> | <url>]
//!                [--window [--fixture <alpha|beta>]]
//!                [--agent-settings]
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
//! through the same pipeline as the PNG slice. Live fetch on
//! navigate is browsing plumbing (M3-02).
//!
//! `--agent-settings` prints the agent settings surface data
//! (models.dev provider picker over the bundled snapshot) and
//! exits — the same view the windowed settings surface renders.

use std::path::PathBuf;

use spiral_browser::{
    fetch_render_and_write, fixture_by_name, provider_picker, run_window, BrowserShell, SliceError,
    WindowConfig, DEFAULT_RENDER_PATH, DEFAULT_SLICE_RENDER_PATH, FIXTURE_CORPUS, HELLO_HEADLINE,
};
use spiral_core::BrowserConfig;

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();

    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut url: Option<String> = None;
    let mut out: Option<PathBuf> = None;
    let mut hello = false;
    let mut window = false;
    let mut agent_settings = false;
    let mut fixture_name: Option<String> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--hello" => hello = true,
            "--window" => window = true,
            "--agent-settings" => agent_settings = true,
            "--fixture" => {
                i += 1;
                if i >= args.len() {
                    return Err("--fixture requires a corpus name".into());
                }
                fixture_name = Some(args[i].clone());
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

    if window {
        // winit owns the main thread and blocks; no async work
        // happens before this point in window mode.
        let name = fixture_name.as_deref().unwrap_or("alpha");
        let fixture = fixture_by_name(name).ok_or_else(|| {
            let known: Vec<&str> = FIXTURE_CORPUS.iter().map(|page| page.name).collect();
            format!("unknown fixture {name:?} (corpus: {})", known.join(", "))
        })?;
        run_window(WindowConfig::default(), fixture)
            .map_err(|err| -> Box<dyn std::error::Error> { Box::new(err) })?;
        return Ok(());
    }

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
