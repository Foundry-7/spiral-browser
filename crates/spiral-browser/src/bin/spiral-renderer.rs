//! `spiral-renderer` — the per-site renderer process binary.
//!
//! Spawned by `spiral_browser::RendererHost` (one process per
//! site, ADR 0008 hybrid isolation) with:
//!
//! ```text
//! spiral-renderer --socket <endpoint> --tab <id> --width <w> --height <h>
//! ```
//!
//! (`<endpoint>` is a Unix socket path on Unix, a
//! `\\.\pipe\…` name on Windows.)
//!
//! It connects to the browser's IPC endpoint, sends the `Hello`
//! handshake, announces readiness, and then serves messages.
//! `Navigate` runs the real fetch → filter → parse → layout →
//! paint → rasterise pipeline in this process (M3-19 slices 1+3):
//! a [`PageSession`] over a filtered client fetches and parses
//! the page, the slice's retained display-list pipeline renders
//! it, and the finished RGBA pixels go back as
//! `RendererToBrowser::Frame` followed by `NavigateComplete`
//! carrying the final URL and document title. `Reload`
//! re-runs the tab's current URL. A failed fetch or render is
//! answered with a bare `NavigateComplete` (no frame), so the
//! shell keeps its previous frame instead of presenting
//! garbage. Channel closure (browser exited or closed the tab)
//! ends the process with success.

#[cfg(any(unix, windows))]
use std::collections::HashMap;
use std::process::ExitCode;

#[cfg(any(unix, windows))]
use spiral_browser::PageSession;
#[cfg(any(unix, windows))]
use spiral_core::{
    validate_frame_rgba, BrowserToRenderer, HelloMessage, IPCMessage, RendererToBrowser, TabId,
};
#[cfg(windows)]
use spiral_ipc::pipe::PipeTransport;
#[cfg(unix)]
use spiral_ipc::unix::UnixTransport;
#[cfg(any(unix, windows))]
use spiral_ipc::IpcTransport;
#[cfg(any(unix, windows))]
use spiral_net::DnsResolver;
#[cfg(any(unix, windows))]
use spiral_network::Client;

#[cfg(not(any(unix, windows)))]
fn main() -> ExitCode {
    eprintln!("spiral-renderer: renderer processes are supported on Unix and Windows only");
    ExitCode::FAILURE
}

#[cfg(any(unix, windows))]
struct RendererArgs {
    socket: String,
    tab_id: TabId,
    width: f32,
    height: f32,
}

#[cfg(any(unix, windows))]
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

#[cfg(any(unix, windows))]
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

/// A page session over a filtered client: the same default
/// filter policy the headless slice installs, so tracker hosts
/// are refused before any dial from this process. (Per-hop
/// `SecurityContext` enforcement on this fetch path is M3-22.)
#[cfg(any(unix, windows))]
fn make_session() -> Result<PageSession, String> {
    let mut resolver = DnsResolver::new();
    resolver
        .init()
        .map_err(|err| format!("dns resolver init failed: {err}"))?;
    let mut client = Client::new(resolver);
    client.set_filter(Some(Box::new(spiral_filter::Filter::with_default_policy())));
    Ok(PageSession::with_client(client))
}

/// Send a bare completion with no frame (the failure answer:
/// the shell keeps whatever it was already presenting).
#[cfg(any(unix, windows))]
async fn send_bare_complete(
    transport: &mut Box<dyn IpcTransport>,
    tab_id: TabId,
    url: String,
) -> Result<(), Box<dyn std::error::Error>> {
    transport
        .send(&IPCMessage::RendererToBrowser(
            RendererToBrowser::NavigateComplete {
                tab_id,
                url,
                title: String::new(),
            },
        ))
        .await?;
    Ok(())
}

/// Fetch, parse, lay out, paint and rasterise `url` in this
/// process, then answer with `Frame` + `NavigateComplete`.
/// Any failure along the way degrades to a bare completion.
#[cfg(any(unix, windows))]
async fn serve_navigation(
    transport: &mut Box<dyn IpcTransport>,
    sessions: &mut HashMap<TabId, PageSession>,
    tab_id: TabId,
    url: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    use std::collections::hash_map::Entry;
    let session = match sessions.entry(tab_id) {
        Entry::Occupied(entry) => entry.into_mut(),
        Entry::Vacant(entry) => match make_session() {
            Ok(session) => entry.insert(session),
            Err(err) => {
                eprintln!("spiral-renderer: {err}");
                return send_bare_complete(transport, tab_id, url.to_string()).await;
            }
        },
    };
    if let Err(err) = session.navigate(url).await {
        eprintln!("spiral-renderer: navigate {url} failed: {err}");
        return send_bare_complete(transport, tab_id, url.to_string()).await;
    }
    let final_url = session.current_final_url().unwrap_or(url).to_string();
    let title = session.document_title().unwrap_or_default();
    let Some(dom) = session.dom() else {
        return send_bare_complete(transport, tab_id, url.to_string()).await;
    };
    let frame = match spiral_browser::render_dom_frame(dom) {
        Ok(frame) => frame,
        Err(err) => {
            eprintln!("spiral-renderer: render {url} failed: {err}");
            return send_bare_complete(transport, tab_id, final_url).await;
        }
    };
    let (width, height) = (frame.width(), frame.height());
    let mut rgba = Vec::with_capacity(frame.pixels().len() * 4);
    for pixel in frame.pixels() {
        rgba.extend_from_slice(pixel);
    }
    if let Err(err) = validate_frame_rgba(width, height, &rgba) {
        eprintln!("spiral-renderer: refusing to send invalid frame for {url}: {err}");
        return send_bare_complete(transport, tab_id, final_url).await;
    }
    transport
        .send(&IPCMessage::RendererToBrowser(RendererToBrowser::Frame {
            tab_id,
            url: final_url.clone(),
            title: title.clone(),
            width,
            height,
            rgba,
        }))
        .await?;
    transport
        .send(&IPCMessage::RendererToBrowser(
            RendererToBrowser::NavigateComplete {
                tab_id,
                url: final_url,
                title,
            },
        ))
        .await?;
    Ok(())
}

/// Connect, handshake, and serve until the browser closes the
/// channel.
#[cfg(any(unix, windows))]
async fn run(args: RendererArgs) -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(unix)]
    let mut transport: Box<dyn IpcTransport> =
        Box::new(UnixTransport::connect(&args.socket).await?);
    #[cfg(windows)]
    let mut transport: Box<dyn IpcTransport> = {
        // The host creates the pipe instance inside its accept
        // call, which races this connect: retry briefly (the
        // mirror of the named-pipe echo test in spiral-ipc).
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(9);
        loop {
            match PipeTransport::connect(&args.socket).await {
                Ok(transport) => break Box::new(transport),
                Err(err) => {
                    if std::time::Instant::now() >= deadline {
                        return Err(Box::new(err));
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                }
            }
        }
    };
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

    // One page session per tab served by this process (a site
    // process may serve several tabs of the same site).
    let mut sessions: HashMap<TabId, PageSession> = HashMap::new();
    loop {
        let msg = match transport.recv().await {
            Ok(msg) => msg,
            Err(_) => break, // browser closed the channel: clean exit
        };
        match msg {
            IPCMessage::BrowserToRenderer(BrowserToRenderer::Navigate { tab_id, url }) => {
                serve_navigation(&mut transport, &mut sessions, tab_id, &url).await?;
            }
            IPCMessage::BrowserToRenderer(BrowserToRenderer::Reload { tab_id }) => {
                let url = sessions
                    .get(&tab_id)
                    .and_then(|session| session.current_url().map(str::to_string));
                match url {
                    Some(url) => {
                        serve_navigation(&mut transport, &mut sessions, tab_id, &url).await?;
                    }
                    None => {
                        send_bare_complete(&mut transport, tab_id, String::new()).await?;
                    }
                }
            }
            IPCMessage::BrowserToRenderer(BrowserToRenderer::FindText {
                tab_id,
                request_id,
                query,
            }) => {
                let (current, total) = match sessions.get_mut(&tab_id) {
                    Some(session) => session.find_text(&query).unwrap_or((0, 0)),
                    None => (0, 0),
                };
                transport
                    .send(&IPCMessage::RendererToBrowser(
                        RendererToBrowser::FindResult {
                            tab_id,
                            request_id,
                            current,
                            total,
                        },
                    ))
                    .await?;
            }
            IPCMessage::BrowserToRenderer(BrowserToRenderer::FindAdvance {
                tab_id,
                request_id,
                step,
            }) => {
                let (current, total) = match sessions.get_mut(&tab_id) {
                    Some(session) => {
                        if step >= 0 {
                            let _ = session.find_next();
                        } else {
                            let _ = session.find_previous();
                        }
                        session.find_status()
                    }
                    None => (0, 0),
                };
                transport
                    .send(&IPCMessage::RendererToBrowser(
                        RendererToBrowser::FindResult {
                            tab_id,
                            request_id,
                            current,
                            total,
                        },
                    ))
                    .await?;
            }
            IPCMessage::BrowserToRenderer(BrowserToRenderer::FindClear { tab_id }) => {
                if let Some(session) = sessions.get_mut(&tab_id) {
                    session.clear_find();
                }
            }
            IPCMessage::BrowserToRenderer(_) => {
                // Resize/Log/InputEvent/UpdateDOM/Stop/ScreenshotAck:
                // consumed; input handling lands with the shell
                // routing slice (M3-19 slice 2) and beyond.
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
