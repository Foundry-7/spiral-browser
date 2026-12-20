//! `spiral-renderer` — the per-site renderer process binary.
//!
//! Spawned by `spiral_browser::RendererHost` (one process per
//! site, ADR 0008 hybrid isolation) with:
//!
//! ```text
//! spiral-renderer --socket <path> --tab <id> --width <w> --height <h>
//! ```
//!
//! It connects to the browser's IPC socket, sends the `Hello`
//! handshake, announces readiness, and then serves messages:
//! `Navigate` is answered with `NavigateComplete` echoing the
//! tab and URL (the title stays empty — a real title comes from
//! the document the engine parses, and the headless protocol
//! process parses none; see the module docs in
//! `spiral-browser`'s `renderer_host`), `Reload` re-completes the
//! tab's current URL, and everything else is consumed without
//! reply. Channel closure (browser exited or closed the tab)
//! ends the process with success.
//!
//! This binary is deliberately the protocol-speaking process
//! boundary only. Engine rendering inside it lands with the
//! windowed shell (M3); M2-13 owns spawn, handshake, and routing.

#[cfg(unix)]
use std::collections::HashMap;
use std::process::ExitCode;

#[cfg(unix)]
use spiral_core::{BrowserToRenderer, HelloMessage, IPCMessage, RendererToBrowser, TabId};
#[cfg(unix)]
use spiral_ipc::{unix::UnixTransport, IpcTransport};

#[cfg(not(unix))]
fn main() -> ExitCode {
    eprintln!("spiral-renderer: renderer processes are supported on Unix only");
    ExitCode::FAILURE
}

#[cfg(unix)]
struct RendererArgs {
    socket: String,
    tab_id: TabId,
    width: f32,
    height: f32,
}

#[cfg(unix)]
fn parse_args() -> Result<RendererArgs, String> {
    let mut socket: Option<String> = None;
    let mut tab_id: Option<u64> = None;
    let mut width: Option<f32> = None;
    let mut height: Option<f32> = None;
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0;
    while i < argv.len() {
        let flag = argv[i].as_str();
        let value = argv
            .get(i + 1)
            .ok_or_else(|| format!("{flag} requires a value"))?;
        match flag {
            "--socket" => socket = Some(value.clone()),
            "--tab" => {
                tab_id = Some(
                    value
                        .parse::<u64>()
                        .map_err(|_| format!("--tab value {value:?} is not a u64"))?,
                )
            }
            "--width" => {
                width = Some(
                    value
                        .parse::<f32>()
                        .map_err(|_| format!("--width value {value:?} is not a number"))?,
                )
            }
            "--height" => {
                height = Some(
                    value
                        .parse::<f32>()
                        .map_err(|_| format!("--height value {value:?} is not a number"))?,
                )
            }
            other => return Err(format!("unknown argument: {other}")),
        }
        i += 2;
    }
    Ok(RendererArgs {
        socket: socket.ok_or("--socket is required")?.to_string(),
        tab_id: TabId(tab_id.ok_or("--tab is required")?),
        width: width.ok_or("--width is required")?,
        height: height.ok_or("--height is required")?,
    })
}

#[cfg(unix)]
#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let args = match parse_args() {
        Ok(args) => args,
        Err(err) => {
            eprintln!("spiral-renderer: {err}");
            return ExitCode::FAILURE;
        }
    };
    match run(args).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("spiral-renderer: {err}");
            ExitCode::FAILURE
        }
    }
}

/// Connect, handshake, and serve until the browser closes the
/// channel.
#[cfg(unix)]
async fn run(args: RendererArgs) -> Result<(), Box<dyn std::error::Error>> {
    let mut transport = UnixTransport::connect(&args.socket).await?;
    transport
        .send(&IPCMessage::Hello(HelloMessage {
            tab_id: args.tab_id,
            protocol_version: HelloMessage::PROTOCOL_VERSION,
            viewport_width: args.width,
            viewport_height: args.height,
        }))
        .await?;
    transport
        .send(&IPCMessage::RendererToBrowser(
            RendererToBrowser::RendererReady {
                tab_id: args.tab_id,
            },
        ))
        .await?;

    // Current URL per tab served by this process (a site process
    // may serve several tabs of the same site).
    let mut current_url: HashMap<TabId, String> = HashMap::new();
    loop {
        let msg = match transport.recv().await {
            Ok(msg) => msg,
            Err(_) => break, // browser closed the channel: clean exit
        };
        match msg {
            IPCMessage::BrowserToRenderer(BrowserToRenderer::Navigate { tab_id, url }) => {
                current_url.insert(tab_id, url.clone());
                transport
                    .send(&IPCMessage::RendererToBrowser(
                        RendererToBrowser::NavigateComplete {
                            tab_id,
                            url,
                            title: String::new(),
                        },
                    ))
                    .await?;
            }
            IPCMessage::BrowserToRenderer(BrowserToRenderer::Reload { tab_id }) => {
                let url = current_url.get(&tab_id).cloned().unwrap_or_default();
                transport
                    .send(&IPCMessage::RendererToBrowser(
                        RendererToBrowser::NavigateComplete {
                            tab_id,
                            url,
                            title: String::new(),
                        },
                    ))
                    .await?;
            }
            IPCMessage::BrowserToRenderer(_) => {
                // Resize/Log/InputEvent/UpdateDOM/Stop/ScreenshotAck:
                // consumed; the headless protocol process has no
                // frame to update yet (M3 engine wiring).
            }
            IPCMessage::RendererToBrowser(_) | IPCMessage::Hello(_) => {
                // The browser never sends these envelopes to a
                // renderer; consume and continue rather than die
                // on a peer bug mid-session.
            }
        }
    }
    Ok(())
}
