//! IPC event handling for `BrowserShell`.

use log::{info, warn};

use spiral_core::{BrowserToRenderer, HelloMessage, IPCMessage, LogLevel, RendererToBrowser};
use spiral_ipc::IpcTransport;

use crate::renderer_host::{classify_url, shared_trusted_hosts, IsolationClass};
use crate::tab::TabRegistry;

#[derive(Debug, Clone)]
pub enum ProcessOutcome {
    Idle,
    Reply(Vec<IPCMessage>),
}

#[must_use]
pub fn process_message(registry: &mut TabRegistry, msg: IPCMessage) -> ProcessOutcome {
    match msg {
        IPCMessage::Hello(hello) => handle_hello(registry, hello),
        IPCMessage::RendererToBrowser(ev) => handle_event(registry, ev),
        IPCMessage::BrowserToRenderer(_) => {
            warn!("browser received BrowserToRenderer envelope — ignoring");
            ProcessOutcome::Idle
        }
    }
}

fn handle_hello(registry: &mut TabRegistry, hello: HelloMessage) -> ProcessOutcome {
    if hello.protocol_version != HelloMessage::PROTOCOL_VERSION {
        warn!(
            "renderer protocol version {} != {} — refusing handshake",
            hello.protocol_version,
            HelloMessage::PROTOCOL_VERSION
        );
        return ProcessOutcome::Reply(vec![IPCMessage::BrowserToRenderer(
            BrowserToRenderer::Log {
                level: LogLevel::Warn,
                message: format!(
                    "protocol mismatch: expected {}, got {}",
                    HelloMessage::PROTOCOL_VERSION,
                    hello.protocol_version
                ),
            },
        )]);
    }
    let Some(tab) = registry.get_mut(hello.tab_id) else {
        warn!("renderer handshake for unknown tab {:?}", hello.tab_id);
        return ProcessOutcome::Reply(vec![IPCMessage::BrowserToRenderer(
            BrowserToRenderer::Log {
                level: LogLevel::Error,
                message: format!("unknown tab id {}", hello.tab_id),
            },
        )]);
    };
    tab.set_viewport(hello.viewport_width, hello.viewport_height);
    info!(
        "renderer handshake for tab {} ({}x{})",
        hello.tab_id, hello.viewport_width, hello.viewport_height
    );
    ProcessOutcome::Reply(vec![IPCMessage::BrowserToRenderer(
        BrowserToRenderer::Resize {
            tab_id: hello.tab_id,
            width: hello.viewport_width,
            height: hello.viewport_height,
            scale: 1.0,
            respond: false,
        },
    )])
}

fn refuse_navigation(message: String) -> ProcessOutcome {
    warn!("refusing renderer navigation: {message}");
    ProcessOutcome::Reply(vec![IPCMessage::BrowserToRenderer(
        BrowserToRenderer::Log {
            level: LogLevel::Error,
            message,
        },
    )])
}

fn handle_event(registry: &mut TabRegistry, ev: RendererToBrowser) -> ProcessOutcome {
    match ev {
        // Hover answers are consumed by the window shell's
        // worker exchange, never by this chrome-state loop.
        RendererToBrowser::LinkHover { .. } => ProcessOutcome::Idle,
        // Field acknowledgements and redirect hand-offs are
        // consumed by the window/agent worker exchange
        // (M3-55, M3-37), never here.
        RendererToBrowser::FieldAck { .. }
        | RendererToBrowser::FormRedirect { .. }
        | RendererToBrowser::NavigationRedirect { .. } => ProcessOutcome::Idle,
        RendererToBrowser::RendererReady { tab_id } => {
            info!("renderer ready for tab {tab_id}");
            ProcessOutcome::Idle
        }
        RendererToBrowser::RequestNavigate { tab_id, url } => {
            info!("renderer requests navigate tab {tab_id} -> {url}");
            // No initiator would mean a typed address, which sends
            // Strict cookies, so an unknown page is refused (M3-49).
            let known = registry
                .get_mut(tab_id)
                .and_then(|t| t.page_url.clone().map(|page| (t, page)));
            let Some((t, page)) = known else {
                return refuse_navigation(format!("no page in tab {tab_id} to navigate from"));
            };
            let scheme_ok = spiral_core::Url::parse(&url)
                .is_ok_and(|parsed| matches!(parsed.scheme(), "http" | "https"));
            if !scheme_ok {
                return refuse_navigation(format!(
                    "a page cannot open the non-http(s) URL {url:?}"
                ));
            }
            if classify_url(&url, &shared_trusted_hosts()) == IsolationClass::SharedTrusted {
                return refuse_navigation(format!(
                    "a page cannot open the shared-trusted URL {url:?}"
                ));
            }
            t.url.clone_from(&url);
            t.loading = true;
            t.progress = 0.0;
            t.loaded_at = None;
            ProcessOutcome::Reply(vec![IPCMessage::BrowserToRenderer(
                BrowserToRenderer::Navigate {
                    tab_id,
                    url,
                    initiator: Some(page),
                },
            )])
        }
        RendererToBrowser::NavigateComplete { tab_id, url, title } => {
            info!("renderer reports navigate complete for tab {tab_id}");
            if let Some(t) = registry.get_mut(tab_id) {
                if !url.is_empty() {
                    t.url = url;
                }
                if !title.is_empty() {
                    t.title = title;
                }
                t.mark_loaded();
            }
            ProcessOutcome::Idle
        }
        RendererToBrowser::LoadProgress { tab_id, progress } => {
            if let Some(t) = registry.get_mut(tab_id) {
                t.set_progress(progress);
            }
            ProcessOutcome::Idle
        }
        RendererToBrowser::DOMLoaded { tab_id, title, url } => {
            if let Some(t) = registry.get_mut(tab_id) {
                if !url.is_empty() {
                    t.page_url = Some(url.clone());
                    t.url = url;
                }
                if !title.is_empty() {
                    t.title = title;
                }
            }
            ProcessOutcome::Idle
        }
        RendererToBrowser::ConsoleMessage {
            tab_id: _,
            level,
            text,
        } => {
            match level {
                LogLevel::Error => log::error!("[console] {text}"),
                LogLevel::Warn => log::warn!("[console] {text}"),
                LogLevel::Info => log::info!("[console] {text}"),
                LogLevel::Debug => log::debug!("[console] {text}"),
                LogLevel::Trace => log::trace!("[console] {text}"),
            }
            ProcessOutcome::Idle
        }
        RendererToBrowser::Input {
            tab_id: _,
            event: _,
        } => ProcessOutcome::Idle,
        RendererToBrowser::Screenshot {
            tab_id: _,
            request_id,
        } => ProcessOutcome::Reply(vec![IPCMessage::BrowserToRenderer(
            BrowserToRenderer::ScreenshotAck { request_id },
        )]),
        // M3-19 protocol v3: finished pixels. This generic loop
        // tracks tab chrome state only (the windowed shell owns
        // presentation), so a frame updates URL/title like
        // DOMLoaded and is otherwise dropped.
        RendererToBrowser::FindResult { .. } => ProcessOutcome::Idle,
        // M3-27 protocol v5: agent action results are
        // consumed by the AgentPageSession worker that
        // issued them, never by this chrome-state loop.
        RendererToBrowser::AgentResult { .. } => ProcessOutcome::Idle,
        RendererToBrowser::Frame {
            tab_id, url, title, ..
        } => {
            if let Some(t) = registry.get_mut(tab_id) {
                if !url.is_empty() {
                    t.page_url = Some(url.clone());
                    t.url = url;
                }
                if !title.is_empty() {
                    t.title = title;
                }
            }
            ProcessOutcome::Idle
        }
    }
}

pub async fn run_event_loop<T: IpcTransport>(
    registry: &mut TabRegistry,
    transport: &mut T,
) -> spiral_core::Result<()> {
    loop {
        let msg = match transport.recv().await {
            Ok(m) => m,
            Err(_) => return Ok(()), // channel closed — clean exit
        };
        let outcome = process_message(registry, msg);
        if let ProcessOutcome::Reply(replies) = outcome {
            for r in replies {
                // If the send fails (receiver dropped), exit cleanly.
                if transport.send(&r).await.is_err() {
                    return Ok(());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use spiral_core::{BrowserToRenderer, LogLevel, RendererToBrowser, TabId};

    fn hello(tab: u64) -> IPCMessage {
        IPCMessage::Hello(HelloMessage {
            tab_id: spiral_core::TabId(tab),
            protocol_version: HelloMessage::PROTOCOL_VERSION,
            viewport_width: 800.0,
            viewport_height: 600.0,
        })
    }

    #[test]
    fn hello_records_viewport() {
        let mut reg = TabRegistry::new();
        let id = reg.open("https://example.com/");
        let outcome = process_message(&mut reg, hello(id.0));
        match outcome {
            ProcessOutcome::Reply(replies) => {
                assert_eq!(replies.len(), 1);
                assert!(matches!(
                    &replies[0],
                    IPCMessage::BrowserToRenderer(BrowserToRenderer::Resize { .. })
                ));
            }
            other => panic!("expected Reply, got {other:?}"),
        }
        assert_eq!(reg.get(id).unwrap().viewport_width, 800.0);
    }

    #[test]
    fn hello_with_bad_version_warns() {
        let mut reg = TabRegistry::new();
        let id = reg.open("https://example.com/");
        let bad = IPCMessage::Hello(HelloMessage {
            tab_id: id,
            protocol_version: 99,
            viewport_width: 800.0,
            viewport_height: 600.0,
        });
        let outcome = process_message(&mut reg, bad);
        match outcome {
            ProcessOutcome::Reply(replies) => {
                assert!(matches!(
                    &replies[0],
                    IPCMessage::BrowserToRenderer(BrowserToRenderer::Log {
                        level: LogLevel::Warn,
                        ..
                    })
                ));
            }
            other => panic!("expected Reply, got {other:?}"),
        }
    }

    #[test]
    fn navigate_complete_marks_tab_loaded() {
        let mut reg = TabRegistry::new();
        let id = reg.open("https://example.com/");
        let outcome = process_message(
            &mut reg,
            IPCMessage::RendererToBrowser(RendererToBrowser::NavigateComplete {
                tab_id: id,
                url: "https://example.com/done".to_string(),
                title: "Done".to_string(),
            }),
        );
        assert!(matches!(outcome, ProcessOutcome::Idle));
        let tab = reg.get(id).unwrap();
        assert!(!tab.loading);
        assert_eq!(tab.url, "https://example.com/done");
        assert_eq!(tab.title, "Done");
    }

    fn event(reg: &mut TabRegistry, ev: RendererToBrowser) -> ProcessOutcome {
        process_message(reg, IPCMessage::RendererToBrowser(ev))
    }

    fn draw(reg: &mut TabRegistry, tab_id: TabId, url: &str) {
        let _ = event(
            reg,
            RendererToBrowser::Frame {
                tab_id,
                url: url.to_string(),
                title: String::new(),
                width: 1,
                height: 1,
                rgba: vec![0; 4],
                page_height: 0.0,
                scroll_y: 0.0,
            },
        );
    }

    /// Ask to navigate as the page would. `Some((url, initiator))` is
    /// the navigation sent back; `None` means it was refused.
    fn request(
        reg: &mut TabRegistry,
        tab_id: TabId,
        url: &str,
    ) -> Option<(String, Option<String>)> {
        let ask = RendererToBrowser::RequestNavigate {
            tab_id,
            url: url.to_string(),
        };
        let ProcessOutcome::Reply(replies) = event(reg, ask) else {
            panic!("expected a reply");
        };
        match replies.as_slice() {
            [IPCMessage::BrowserToRenderer(BrowserToRenderer::Navigate {
                url, initiator, ..
            })] => Some((url.clone(), initiator.clone())),
            [IPCMessage::BrowserToRenderer(BrowserToRenderer::Log {
                level: LogLevel::Error,
                ..
            })] => None,
            other => panic!("unexpected replies {other:?}"),
        }
    }

    const PAGE: &str = "https://news.example/";
    const SHOP: &str = "https://shop.example/pay";

    #[test]
    fn request_navigate_names_the_drawn_page() {
        let mut reg = TabRegistry::new();
        let id = reg.open(PAGE);
        draw(&mut reg, id, PAGE);
        let from_page = Some((SHOP.to_string(), Some(PAGE.to_string())));
        assert_eq!(request(&mut reg, id, SHOP), from_page);
        assert_eq!(reg.get(id).unwrap().url, SHOP);

        // Asking again before the first one lands is still the same page.
        assert_eq!(request(&mut reg, id, SHOP), from_page);

        // So is asking after it failed: a completion with no frame.
        let _ = event(
            &mut reg,
            RendererToBrowser::NavigateComplete {
                tab_id: id,
                url: SHOP.to_string(),
                title: String::new(),
            },
        );
        assert_eq!(request(&mut reg, id, SHOP), from_page);

        // Once the new page is drawn, it is the one asking.
        draw(&mut reg, id, SHOP);
        assert_eq!(
            request(&mut reg, id, PAGE),
            Some((PAGE.to_string(), Some(SHOP.to_string())))
        );
    }

    #[test]
    fn request_navigate_is_refused_without_a_known_page() {
        let mut reg = TabRegistry::new();
        let id = reg.open(PAGE);
        assert_eq!(request(&mut reg, id, SHOP), None);
        assert_eq!(request(&mut reg, TabId(999), SHOP), None);
        assert_eq!(reg.get(id).unwrap().url, PAGE);
    }

    #[test]
    fn request_navigate_to_a_shared_trusted_url_is_refused() {
        let mut reg = TabRegistry::new();
        let id = reg.open(PAGE);
        draw(&mut reg, id, PAGE);
        for url in ["about:blank", "spiral-fixture://alpha/"] {
            assert_eq!(request(&mut reg, id, url), None, "{url}");
        }
        assert_eq!(reg.get(id).unwrap().url, PAGE);
    }
}
