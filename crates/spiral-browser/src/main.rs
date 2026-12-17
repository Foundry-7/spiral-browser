//! Spiral Browser — Main Process
//!
//! Binary entry point. Initialises logging, then processes the
//! command-line arguments:
//!
//! ```text
//! spiral-browser [--out <path>] [--url <url> | <url>]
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

use std::path::PathBuf;

use spiral_browser::{
    fetch_render_and_write, BrowserShell, SliceError, DEFAULT_RENDER_PATH,
    DEFAULT_SLICE_RENDER_PATH, HELLO_HEADLINE,
};
use spiral_core::BrowserConfig;

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();

    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut url: Option<String> = None;
    let mut out: Option<PathBuf> = None;
    let mut hello = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--hello" => hello = true,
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
