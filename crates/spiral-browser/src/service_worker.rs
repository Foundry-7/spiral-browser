//! Service worker registry and interception (M3-03, ADR 0032).
//!
//! The browser process owns registration: it fetches the
//! script through its (confined-by-default) client, spawns
//! the worker thread in service scope, and drives the
//! install → activate lifecycle synchronously before the
//! registration counts as `Activated`. Fetch interception
//! runs at the [`PageSession`](crate::mcp::PageSession)
//! navigate seam: an activated registration whose scope
//! prefixes the request URL gets the fetch event first;
//! `Responded` replaces the network response, `PassThrough`
//! proceeds to the network, `Failed` surfaces as a network
//! error for that navigation. Dispatch is synchronous
//! (bounded wait on the worker thread), which blocks the
//! calling async task for the handler's duration — a
//! recorded slice limitation; script `fetch()` inside the
//! worker resolves through the same confined factory.
//!
//! Script fetching for `importScripts`/worker-`fetch` uses
//! fresh clients from a factory (no pooling): the resolver
//! runs on worker threads, outside any caller runtime, and
//! builds a short-lived runtime per call.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use spiral_net::DnsResolver;
use spiral_network::Client;
use spiral_vortex::worker::{FetchOutcome, ScriptResolver, WorkerHost, WorkerScopeKind};
use spiral_vortex::Vortex;

/// Lifecycle state of one registration (subset of the
/// service worker lifecycle: `install` then `activate`,
/// run to completion during registration).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SwState {
    Installing,
    Installed,
    Activating,
    Activated,
    Redundant,
}

/// Snapshot of one registration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RegistrationInfo {
    /// Scope URL prefix this registration controls.
    pub scope: String,
    /// Script URL it was registered from.
    pub script_url: String,
    /// Current lifecycle state.
    pub state: SwState,
}

struct Registration {
    info: RegistrationInfo,
    host: Mutex<Option<WorkerHost>>,
}

type ClientFactory = Arc<dyn Fn() -> Client<DnsResolver> + Send + Sync>;

fn confined_factory() -> ClientFactory {
    Arc::new(|| {
        let mut resolver = DnsResolver::new();
        let _ = resolver.init();
        let mut client = Client::new(resolver);
        client.confine_egress();
        client
    })
}

fn fetch_text(factory: &ClientFactory, url: &str) -> Result<(u16, String), String> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|err| err.to_string())?;
    runtime.block_on(async {
        let client = factory();
        let mut response = client
            .get_streaming(url)
            .await
            .map_err(|err| err.to_string())?;
        let status = response.status();
        let mut body: Vec<u8> = Vec::new();
        while let Some(chunk) = response.next_chunk().await.map_err(|err| err.to_string())? {
            body.extend_from_slice(&chunk);
        }
        Ok((status, String::from_utf8_lossy(&body).into_owned()))
    })
}

/// Registry of service worker registrations, keyed by scope.
pub struct ServiceWorkerRegistry {
    registrations: Mutex<HashMap<String, Arc<Registration>>>,
    factory: ClientFactory,
    resolver: ScriptResolver,
}

impl ServiceWorkerRegistry {
    /// A registry whose script fetches and worker fetches go
    /// through freshly built egress-confined clients.
    #[must_use]
    pub fn new() -> Self {
        Self::with_factory(confined_factory())
    }

    /// A registry over an explicit client factory (tests
    /// inject loopback-allowed clients).
    #[must_use]
    pub fn with_factory(factory: ClientFactory) -> Self {
        let resolver_factory = factory.clone();
        let resolver: ScriptResolver =
            Arc::new(move |url: &str| fetch_text(&resolver_factory, url));
        Self {
            registrations: Mutex::new(HashMap::new()),
            factory,
            resolver,
        }
    }

    /// Fetch `script_url`, spawn its service worker, and run
    /// install/activate to completion. The scope defaults to
    /// the script URL's directory; an explicit scope outside
    /// that directory is refused. Re-registering an already
    /// activated scope returns the existing registration.
    ///
    /// Synchronous: it block_on's its own short-lived runtime
    /// per fetch, so it must not be called from inside an
    /// existing tokio runtime (the JS hook and shell startup
    /// call it from plain threads; async callers should use
    /// `tokio::task::spawn_blocking`).
    pub fn register_script(
        &self,
        script_url: &str,
        scope: Option<&str>,
    ) -> Result<RegistrationInfo, String> {
        // Parse properly (review round 1): string surgery on
        // the raw URL mis-derives the directory for pathless
        // URLs (`https://host` -> `https://`) and lets any
        // same-scheme scope through the prefix check.
        let parsed_script = spiral_core::Url::parse(script_url)
            .map_err(|err| format!("invalid service worker script URL {script_url}: {err}"))?;
        let script_path = parsed_script.path();
        let script_dir_path = match script_path.rfind('/') {
            Some(index) => &script_path[..=index],
            None => "/",
        };
        let script_origin = parsed_script.serialised_origin();
        let scope = match scope {
            Some(explicit) => {
                let parsed_scope = spiral_core::Url::parse(explicit)
                    .map_err(|err| format!("invalid service worker scope {explicit}: {err}"))?;
                if parsed_scope.serialised_origin() != script_origin
                    || !parsed_scope.path().starts_with(script_dir_path)
                {
                    return Err(format!(
                        "scope {explicit} is outside the script directory {script_origin}{script_dir_path}"
                    ));
                }
                explicit.to_string()
            }
            None => format!("{script_origin}{script_dir_path}"),
        };
        let scope = scope.as_str();
        if let Some(existing) = self.registration_info(scope) {
            if existing.state == SwState::Activated {
                return Ok(existing);
            }
        }
        let (status, script) = fetch_text(&self.factory, script_url)?;
        if status >= 400 {
            return Err(format!(
                "service worker script {script_url} returned HTTP {status}"
            ));
        }
        let host = WorkerHost::spawn(script, self.resolver.clone(), WorkerScopeKind::Service)
            .map_err(|err| format!("service worker spawn failed: {err}"))?;
        let mut registration = Registration {
            info: RegistrationInfo {
                scope: scope.to_string(),
                script_url: script_url.to_string(),
                state: SwState::Installing,
            },
            host: Mutex::new(Some(host)),
        };
        let lifecycle = |registration: &mut Registration, kind: &str, next: SwState| {
            registration.info.state = next;
            let guard = registration.host.lock().expect("host lock");
            let host = guard.as_ref().expect("host present during lifecycle");
            host.dispatch_lifecycle(kind, Duration::from_secs(5))
        };
        if let Err(err) = lifecycle(&mut registration, "install", SwState::Installing) {
            return Err(format!("service worker install failed: {err}"));
        }
        registration.info.state = SwState::Installed;
        if let Err(err) = lifecycle(&mut registration, "activate", SwState::Activating) {
            return Err(format!("service worker activate failed: {err}"));
        }
        registration.info.state = SwState::Activated;
        let info = registration.info.clone();
        self.registrations
            .lock()
            .expect("registrations lock")
            .insert(scope.to_string(), Arc::new(registration));
        Ok(info)
    }

    /// Snapshot of the registration for `scope`, if any.
    #[must_use]
    pub fn registration_info(&self, scope: &str) -> Option<RegistrationInfo> {
        self.registrations
            .lock()
            .expect("registrations lock")
            .get(scope)
            .map(|registration| registration.info.clone())
    }

    /// All registrations, sorted by scope.
    #[must_use]
    pub fn registrations(&self) -> Vec<RegistrationInfo> {
        let mut infos: Vec<RegistrationInfo> = self
            .registrations
            .lock()
            .expect("registrations lock")
            .values()
            .map(|registration| registration.info.clone())
            .collect();
        infos.sort_by(|a, b| a.scope.cmp(&b.scope));
        infos
    }

    /// Remove the registration for `scope`, terminating its
    /// worker. Returns whether one existed.
    pub fn unregister(&self, scope: &str) -> bool {
        let removed = self
            .registrations
            .lock()
            .expect("registrations lock")
            .remove(scope);
        if let Some(registration) = removed {
            if let Ok(mut host) = registration.host.lock() {
                let _ = host.take();
            }
            true
        } else {
            false
        }
    }

    /// Offer a request to the longest-scope activated
    /// registration prefixing `url`. `None` when no
    /// registration's scope matches (caller fetches itself).
    #[must_use]
    pub fn intercept(&self, url: &str, method: &str) -> Option<FetchOutcome> {
        let best = {
            let registrations = self.registrations.lock().expect("registrations lock");
            registrations
                .values()
                .filter(|registration| {
                    registration.info.state == SwState::Activated
                        && url.starts_with(&registration.info.scope)
                })
                .max_by_key(|registration| registration.info.scope.len())
                .map(Arc::clone)
        }?;
        let guard = best.host.lock().expect("host lock");
        let host = guard.as_ref()?;
        Some(
            match host.dispatch_fetch(url, method, Duration::from_secs(5)) {
                Ok(outcome) => outcome,
                Err(message) => FetchOutcome::Failed(message),
            },
        )
    }
}

impl Default for ServiceWorkerRegistry {
    fn default() -> Self {
        Self::new()
    }
}

/// Bind `registry` behind `navigator.serviceWorker.register`
/// on `vortex`: page scripts registering a service worker
/// land in this registry (the hook runs synchronously;
/// registration fetches on its own short-lived runtime).
pub fn bind_service_worker_hook(vortex: &mut Vortex, registry: Arc<ServiceWorkerRegistry>) {
    let hook: spiral_vortex::worker::ServiceWorkerHook =
        Arc::new(move |script_url: &str, scope: Option<&str>| {
            registry
                .register_script(script_url, scope)
                .map(|info| info.scope)
        });
    vortex.set_service_worker_hook(Some(hook));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::PageSession;
    use spiral_net::EgressPolicy;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    /// Loopback origin serving `routes` (path → (status, body))
    /// until the test process exits (accept thread per test).
    fn serve_routes(routes: &'static [(&'static str, u16, &'static str)]) -> u16 {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind loopback");
        let port = listener.local_addr().expect("addr").port();
        std::thread::spawn(move || loop {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            let mut buf = [0u8; 8192];
            let read = stream.read(&mut buf).unwrap_or(0);
            let request = String::from_utf8_lossy(&buf[..read]);
            let path = request
                .split_whitespace()
                .nth(1)
                .unwrap_or("/")
                .split('?')
                .next()
                .unwrap_or("/")
                .to_string();
            let (status, body) = routes
                .iter()
                .find(|(route, _, _)| *route == path.as_str())
                .map(|(_, status, body)| (*status, *body))
                .unwrap_or((404, "not here"));
            let response = format!(
                "HTTP/1.1 {status} X\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = stream.write_all(response.as_bytes());
            let _ = stream.flush();
        });
        port
    }

    fn loopback_factory(port: u16) -> ClientFactory {
        Arc::new(move || {
            let mut resolver = DnsResolver::new();
            let _ = resolver.init();
            let mut client = Client::new(resolver);
            client.set_egress_policy(Some(
                EgressPolicy::confined()
                    .with_allowed_hosts(["127.0.0.1"])
                    .with_allowed_ports([port])
                    .with_loopback_allowed(true),
            ));
            client
        })
    }

    const SW_SCRIPT: &str = "globalThis.__log = []; \
        self.addEventListener('install', () => { globalThis.__log.push('installed'); }); \
        self.addEventListener('activate', () => { globalThis.__log.push('activated'); }); \
        self.addEventListener('fetch', (e) => { \
          if (e.request.url.includes('/svc')) { \
            e.respondWith(new Response('<html><body>from-sw</body></html>', {status: 200})); \
          } \
        });";

    fn loopback_setup() -> (u16, Arc<ServiceWorkerRegistry>) {
        let port = serve_routes(&[
            ("/sw.js", 200, SW_SCRIPT),
            (
                "/sw-interval.js",
                200,
                "self.addEventListener('install', () => { setInterval(() => {}, 5); });",
            ),
            ("/static/sw.js", 200, SW_SCRIPT),
            ("/svc/page", 200, "<html><body>network-page</body></html>"),
            (
                "/other/page",
                200,
                "<html><body>other-network</body></html>",
            ),
        ]);
        let registry = Arc::new(ServiceWorkerRegistry::with_factory(loopback_factory(port)));
        (port, registry)
    }

    #[test]
    fn register_runs_lifecycle_to_activated() {
        let (port, registry) = loopback_setup();
        let script_url = format!("http://127.0.0.1:{port}/sw.js");
        let info = registry
            .register_script(&script_url, None)
            .expect("register");
        assert_eq!(info.state, SwState::Activated);
        assert_eq!(info.scope, format!("http://127.0.0.1:{port}/"));
        assert_eq!(registry.registrations().len(), 1);
        // Idempotent re-register returns the same registration.
        let again = registry
            .register_script(&script_url, None)
            .expect("re-register");
        assert_eq!(again.scope, info.scope);
        assert_eq!(registry.registrations().len(), 1);
    }

    #[test]
    fn scope_validation_rejects_pathless_and_cross_origin_bypasses() {
        let (port, registry) = loopback_setup();
        // Pathless script URL: naive rfind('/') would derive
        // scope "http://" and accept anything (round-1 probe).
        let err = registry
            .register_script("http://127.0.0.1:1", Some("http://evil.example/"))
            .expect_err("cross-origin scope must be refused");
        assert!(err.contains("outside the script directory"), "{err}");
        // Same host, wrong port = different origin.
        let script_url = format!("http://127.0.0.1:{port}/sw.js");
        let wrong_port_scope = format!("http://127.0.0.1:{}/", port + 1);
        let err = registry
            .register_script(&script_url, Some(&wrong_port_scope))
            .expect_err("wrong-origin scope must be refused");
        assert!(err.contains("outside the script directory"), "{err}");
        // A scope wider than the script directory (parent of
        // /static/) is refused; narrower scopes under it are
        // legal and not exercised here.
        let nested_script = format!("http://127.0.0.1:{port}/static/sw.js");
        let err = registry
            .register_script(&nested_script, Some(&format!("http://127.0.0.1:{port}/")))
            .expect_err("parent scope must be refused");
        assert!(err.contains("outside the script directory"), "{err}");
    }

    #[test]
    fn lifecycle_with_pending_interval_still_activates() {
        // An install handler that schedules a repeating timer
        // must not hang registration (round-1 blocker: the
        // lifecycle idle test waited on all pending work).
        let (port, registry) = loopback_setup();
        let script_url = format!("http://127.0.0.1:{port}/sw-interval.js");
        let started = std::time::Instant::now();
        let info = registry
            .register_script(&script_url, None)
            .expect("register despite interval");
        assert_eq!(info.state, SwState::Activated);
        assert!(
            started.elapsed() < std::time::Duration::from_secs(10),
            "registration took too long: {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn scope_outside_script_directory_is_refused() {
        let (port, registry) = loopback_setup();
        let script_url = format!("http://127.0.0.1:{port}/static/sw.js");
        let bad_scope = format!("http://127.0.0.1:{port}/other/");
        let err = registry
            .register_script(&script_url, Some(&bad_scope))
            .expect_err("outside scope must fail");
        assert!(err.contains("outside the script directory"), "{err}");
    }

    #[test]
    fn intercept_replaces_response_and_passes_through() {
        let (port, registry) = loopback_setup();
        let script_url = format!("http://127.0.0.1:{port}/sw.js");
        // Synchronous registration (own runtime per fetch);
        // navigations below run on an explicit runtime.
        registry
            .register_script(&script_url, None)
            .expect("register");

        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        runtime.block_on(async {
            let mut resolver = DnsResolver::new();
            let _ = resolver.init();
            let mut session = PageSession::with_client(Client::new(resolver));
            session.set_service_workers(Some(registry.clone()));

            let svc_url = format!("http://127.0.0.1:{port}/svc/page");
            session.navigate(&svc_url).await.expect("navigate svc");
            let snapshot = session.snapshot(None).expect("snapshot");
            assert!(snapshot.contains("from-sw"), "{snapshot}");
            assert!(!snapshot.contains("network-page"), "{snapshot}");

            let other_url = format!("http://127.0.0.1:{port}/other/page");
            session.navigate(&other_url).await.expect("navigate other");
            let snapshot = session.snapshot(None).expect("snapshot 2");
            assert!(snapshot.contains("other-network"), "{snapshot}");
        });
    }

    #[tokio::test]
    async fn intercept_without_registration_fetches_network() {
        let (port, _registry) = loopback_setup();
        let factory = loopback_factory(port);
        let mut session = PageSession::with_client(factory());
        let url = format!("http://127.0.0.1:{port}/svc/page");
        session.navigate(&url).await.expect("navigate");
        let snapshot = session.snapshot(None).expect("snapshot");
        assert!(snapshot.contains("network-page"), "{snapshot}");
    }

    #[test]
    fn navigator_register_hook_uses_the_registry() {
        let (port, registry) = loopback_setup();
        let script_url = format!("http://127.0.0.1:{port}/sw.js");
        let mut vortex = Vortex::new();
        vortex.init().expect("init");
        bind_service_worker_hook(&mut vortex, registry.clone());
        vortex
            .execute(&format!(
                "globalThis.__scope = ''; \
                 navigator.serviceWorker.register('{script_url}')\
                   .then((r) => {{ globalThis.__scope = r.scope; }});"
            ))
            .expect("execute register");
        assert_eq!(
            vortex.execute("globalThis.__scope").expect("read scope"),
            spiral_vortex::JsValue::String(format!("http://127.0.0.1:{port}/"))
        );
        assert_eq!(registry.registrations().len(), 1);
    }
}
