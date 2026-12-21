//! Worker hosting (M3-03): dedicated workers and service
//! workers run on their own threads, each with its own
//! [`Interpreter`](crate::vm::interpreter::Interpreter) —
//! Vortex values are `Rc`-shared and thread-local by design,
//! so nothing `JsValue`-shaped crosses a thread boundary.
//! What crosses is [`PortableValue`]: the plain-data subset
//! of structured clone (mirroring that algorithm's
//! exclusions — functions, promises, proxies, symbols and
//! bigints are errors, and cycles are rejected because a
//! portable tree cannot represent them; both are recorded
//! subset limitations, not silent drops).
//!
//! The host ([`WorkerHost`]) spawns the thread, runs the
//! initial script, then pumps the interpreter's event loop
//! (microtasks + due timers) between commands: posted
//! messages, lifecycle events (`install`/`activate`), and
//! service-worker `fetch` dispatches with a synchronous
//! reply. Script text for `importScripts` and worker
//! `fetch()` comes from a caller-supplied
//! [`ScriptResolver`] — the engine never touches the network
//! itself; the browser process owns fetching (and its
//! egress policy) and hands the resolver in.

use std::collections::HashSet;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::builtins::promise::{
    create_promise, is_promise, reject_promise, resolve_promise, settled_promise_value,
};
use crate::error::VortexError;
use crate::lexer;
use crate::parser;
use crate::value::object::JsObject;
use crate::value::JsValue;
use crate::vm::interpreter::{first_arg, FlowError, Interpreter, Job};

/// Resolves a script/fetch URL to `(status, body)` from
/// inside a worker thread. The browser process supplies the
/// real implementation (confined client); tests supply a map.
/// `importScripts` errors on status >= 400 or `Err`;
/// worker `fetch()` resolves with the status/body as given.
pub type ScriptResolver = Arc<dyn Fn(&str) -> Result<(u16, String), String> + Send + Sync>;

/// Host hook behind `navigator.serviceWorker.register`:
/// `(script_url, scope)` → registered scope, or an error
/// message to reject the promise with. Installed by the
/// browser process (which owns fetching/registration);
/// the engine stores it and the native reads it at call time.
pub type ServiceWorkerHook =
    Arc<dyn Fn(&str, Option<&str>) -> Result<String, String> + Send + Sync>;

/// The plain-data subset of a JS value that may cross a
/// worker thread boundary (structured-clone portable form).
#[derive(Clone, Debug, PartialEq)]
pub enum PortableValue {
    Undefined,
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    Array(Vec<PortableValue>),
    Object(Vec<(String, PortableValue)>),
}

/// Render a flow error for host-side reporting (worker
/// threads have no JS caller to throw into).
pub(crate) fn flow_text(error: FlowError) -> String {
    match error {
        FlowError::Engine(engine_error) => engine_error.to_string(),
        FlowError::Throw(value) => value.to_string(),
        FlowError::Suspend { .. } => "async suspension escaped its driver".to_string(),
    }
}

fn portable_error(message: &str) -> FlowError {
    FlowError::Engine(VortexError::TypeError(format!(
        "could not be cloned: {message}"
    )))
}

/// Convert a JS value to its portable form in this
/// interpreter (getters fire, per structured clone).
/// Functions, promises, proxies, symbols, bigints and
/// cyclic graphs are errors.
pub(crate) fn to_portable(
    interp: &mut Interpreter,
    value: &JsValue,
) -> Result<PortableValue, FlowError> {
    let mut ancestors: HashSet<usize> = HashSet::new();
    to_portable_inner(interp, value, &mut ancestors)
}

fn to_portable_inner(
    interp: &mut Interpreter,
    value: &JsValue,
    ancestors: &mut HashSet<usize>,
) -> Result<PortableValue, FlowError> {
    match value {
        JsValue::Undefined => Ok(PortableValue::Undefined),
        JsValue::Null => Ok(PortableValue::Null),
        JsValue::Bool(b) => Ok(PortableValue::Bool(*b)),
        JsValue::Number(n) => Ok(PortableValue::Number(*n)),
        JsValue::String(s) => Ok(PortableValue::String(s.clone())),
        JsValue::Symbol => Err(portable_error("Symbol")),
        JsValue::BigInt => Err(portable_error("BigInt")),
        JsValue::Object(obj) | JsValue::Function(obj) => {
            if obj.proxy().is_some() {
                return Err(portable_error("Proxy"));
            }
            if obj.has_promise_state() {
                return Err(portable_error("Promise"));
            }
            if obj.callable().is_some() {
                return Err(portable_error("Function"));
            }
            let id = obj.identity_id();
            if !ancestors.insert(id) {
                return Err(portable_error("cyclic value"));
            }
            let result = object_to_portable(interp, obj, ancestors);
            ancestors.remove(&id);
            result
        }
    }
}

fn object_to_portable(
    interp: &mut Interpreter,
    obj: &JsObject,
    ancestors: &mut HashSet<usize>,
) -> Result<PortableValue, FlowError> {
    if obj.class == "Array" {
        let length = match obj.get_own("length") {
            Some(JsValue::Number(n)) => n as usize,
            _ => 0,
        };
        let mut items = Vec::with_capacity(length);
        for index in 0..length {
            let item = match obj.own_descriptor(&index.to_string()) {
                Some(desc) if desc.is_enumerable() => {
                    desc.data_value().unwrap_or(JsValue::Undefined)
                }
                _ => JsValue::Undefined,
            };
            items.push(to_portable_inner(interp, &item, ancestors)?);
        }
        return Ok(PortableValue::Array(items));
    }
    let mut entries = Vec::new();
    for (key, desc) in obj.descriptors() {
        if !desc.is_enumerable() {
            continue;
        }
        let value = if desc.is_accessor() {
            let source_value = JsValue::Object(obj.clone());
            interp.get_property(&source_value, &key)?
        } else {
            desc.data_value().unwrap_or(JsValue::Undefined)
        };
        entries.push((key, to_portable_inner(interp, &value, ancestors)?));
    }
    Ok(PortableValue::Object(entries))
}

/// Build a JS value from portable form in this interpreter.
/// Objects are plain `Object`s (prototypes do not cross
/// threads); arrays are real arrays.
pub(crate) fn from_portable(interp: &Interpreter, value: &PortableValue) -> JsValue {
    match value {
        PortableValue::Undefined => JsValue::Undefined,
        PortableValue::Null => JsValue::Null,
        PortableValue::Bool(b) => JsValue::Bool(*b),
        PortableValue::Number(n) => JsValue::Number(*n),
        PortableValue::String(s) => JsValue::String(s.clone()),
        PortableValue::Array(items) => {
            let elements: Vec<JsValue> = items
                .iter()
                .map(|item| from_portable(interp, item))
                .collect();
            interp.create_array(elements)
        }
        PortableValue::Object(entries) => {
            let object = interp.create_object("Object", None);
            if let Some(obj) = object.as_object() {
                for (key, item) in entries {
                    obj.set(key.clone(), from_portable(interp, item));
                }
            }
            object
        }
    }
}

/// Which global shape the worker thread installs.
/// Service workers additionally get `Response`, `skipWaiting`,
/// `clients.claim`, and fetch-event dispatch support.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkerScopeKind {
    Dedicated,
    Service,
}

/// Outcome of a service-worker fetch dispatch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FetchOutcome {
    /// The handler called `respondWith` with a settled
    /// response: HTTP status + body text.
    Responded { status: u16, body: String },
    /// No listener claimed the fetch (or none registered):
    /// the browser performs the network fetch itself.
    PassThrough,
    /// A listener claimed the fetch but produced no usable
    /// response (rejection, bad shape, timeout). The browser
    /// surfaces this as a network failure for the request
    /// rather than silently falling through.
    Failed(String),
}

/// Messages leaving a worker thread.
#[derive(Clone, Debug, PartialEq)]
pub enum WorkerMessage {
    /// `postMessage` payload from inside the worker.
    Message(PortableValue),
    /// Script/pump error text (the worker keeps running
    /// unless it could not start).
    Error(String),
    /// The worker thread exited (close(), shutdown, or a
    /// startup failure after the initial script error).
    Terminated,
}

enum Command {
    PostMessage(PortableValue),
    Lifecycle {
        kind: String,
        timeout: Duration,
        reply: Sender<Result<(), String>>,
    },
    DispatchFetch {
        url: String,
        method: String,
        timeout: Duration,
        reply: Sender<FetchOutcome>,
    },
    Shutdown,
}

/// A running worker thread and the host side of its channels.
pub struct WorkerHost {
    to_worker: Sender<Command>,
    from_worker: Receiver<WorkerMessage>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl WorkerHost {
    /// Spawn a worker thread running `script` with `resolver`
    /// backing `importScripts`/`fetch`, in `kind` scope.
    /// The initial script runs before this returns; a script
    /// error is delivered as the first [`WorkerMessage::Error`]
    /// and the thread exits (observe via `try_recv_message` /
    /// `recv_message_timeout`, or `is_alive`).
    pub fn spawn(
        script: String,
        resolver: ScriptResolver,
        kind: WorkerScopeKind,
    ) -> Result<Self, String> {
        let (to_worker, from_worker_cmd) = channel::<Command>();
        let (to_host, from_worker) = channel::<WorkerMessage>();
        let handle = std::thread::Builder::new()
            .name("spiral-worker".to_string())
            .spawn(move || {
                run_worker_thread(script, resolver, kind, from_worker_cmd, to_host);
            })
            .map_err(|err| format!("worker thread spawn failed: {err}"))?;
        Ok(Self {
            to_worker,
            from_worker,
            handle: Some(handle),
        })
    }

    /// Whether the worker thread is still running.
    #[must_use]
    pub fn is_alive(&self) -> bool {
        self.handle.as_ref().is_some_and(|h| !h.is_finished())
    }

    /// Queue a message for the worker's `message` listeners.
    pub fn post_message(&self, value: PortableValue) -> Result<(), String> {
        self.to_worker
            .send(Command::PostMessage(value))
            .map_err(|_| "worker thread is gone".to_string())
    }

    /// Dispatch a lifecycle event (`install`, `activate`)
    /// and wait until the worker goes idle (microtasks
    /// drained, no due timers) or `timeout` passes.
    pub fn dispatch_lifecycle(&self, kind: &str, timeout: Duration) -> Result<(), String> {
        let (reply_tx, reply_rx) = channel();
        self.to_worker
            .send(Command::Lifecycle {
                kind: kind.to_string(),
                timeout,
                reply: reply_tx,
            })
            .map_err(|_| "worker thread is gone".to_string())?;
        reply_rx
            .recv_timeout(timeout)
            .map_err(|_| format!("lifecycle event {kind:?} timed out"))?
    }

    /// Dispatch a service-worker `fetch` event and wait for
    /// its outcome (see [`FetchOutcome`]).
    pub fn dispatch_fetch(
        &self,
        url: &str,
        method: &str,
        timeout: Duration,
    ) -> Result<FetchOutcome, String> {
        let (reply_tx, reply_rx) = channel();
        self.to_worker
            .send(Command::DispatchFetch {
                url: url.to_string(),
                method: method.to_string(),
                timeout,
                reply: reply_tx,
            })
            .map_err(|_| "worker thread is gone".to_string())?;
        reply_rx
            .recv_timeout(timeout + Duration::from_millis(250))
            .map_err(|_| "fetch dispatch timed out".to_string())
    }

    /// Next worker message, waiting up to `timeout`.
    pub fn recv_message_timeout(&self, timeout: Duration) -> Option<WorkerMessage> {
        self.from_worker.recv_timeout(timeout).ok()
    }

    /// Next worker message without waiting.
    pub fn try_recv_message(&self) -> Option<WorkerMessage> {
        self.from_worker.try_recv().ok()
    }

    /// Ask the worker to exit and join its thread.
    pub fn shutdown(mut self) {
        let _ = self.to_worker.send(Command::Shutdown);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for WorkerHost {
    fn drop(&mut self) {
        // Detach, do not join: a worker stuck in an infinite
        // script cannot be interrupted safely, and Drop must
        // never hang the dropping process with it. The
        // thread observes Shutdown at its next poll (<=50ms
        // when idle) and exits; a stuck thread leaks until
        // process exit. Explicit `shutdown()` joins for
        // callers that need the guarantee.
        if self.handle.take().is_some() {
            let _ = self.to_worker.send(Command::Shutdown);
        }
    }
}

fn run_worker_thread(
    script: String,
    resolver: ScriptResolver,
    kind: WorkerScopeKind,
    commands: Receiver<Command>,
    out: Sender<WorkerMessage>,
) {
    let mut interp = Interpreter::new();
    install_worker_globals(&mut interp, kind, &out, resolver);
    match execute_source(&mut interp, &script) {
        Ok(()) => {}
        Err(message) => {
            let _ = out.send(WorkerMessage::Error(message));
            let _ = out.send(WorkerMessage::Terminated);
            return;
        }
    }
    if let Err(err) = interp.pump_events() {
        let _ = out.send(WorkerMessage::Error(err.to_string()));
    }
    loop {
        if interp.worker_closed {
            break;
        }
        let wait = interp
            .next_timer_in()
            .map(|due| due.min(Duration::from_millis(50)))
            .unwrap_or(Duration::from_millis(50));
        match commands.recv_timeout(wait) {
            Ok(Command::PostMessage(value)) => {
                if let Err(message) = dispatch_message(&mut interp, &value) {
                    let _ = out.send(WorkerMessage::Error(message));
                }
                pump_and_report(&mut interp, &out);
            }
            Ok(Command::Lifecycle {
                kind,
                timeout,
                reply,
            }) => {
                let result = dispatch_lifecycle(&mut interp, &kind, timeout);
                let _ = reply.send(result);
            }
            Ok(Command::DispatchFetch {
                url,
                method,
                timeout,
                reply,
            }) => {
                let outcome = handle_fetch(&mut interp, &url, &method, timeout);
                let _ = reply.send(outcome);
            }
            Ok(Command::Shutdown) => break,
            Err(_) => {
                // Timeout: poll timers/microtasks below.
                pump_and_report(&mut interp, &out);
            }
        }
    }
    let _ = out.send(WorkerMessage::Terminated);
}

fn pump_and_report(interp: &mut Interpreter, out: &Sender<WorkerMessage>) {
    if let Err(err) = interp.pump_events() {
        let _ = out.send(WorkerMessage::Error(err.to_string()));
    }
}

fn execute_source(interp: &mut Interpreter, source: &str) -> Result<(), String> {
    let tokens = lexer::lex(source);
    let program = parser::parse(&tokens).map_err(|err| err.to_string())?;
    interp
        .run(&program)
        .map(|_| ())
        .map_err(|err| err.to_string())
}

fn make_event(interp: &Interpreter, ty: &str) -> JsValue {
    let event = interp.create_object("Event", None);
    if let Some(obj) = event.as_object() {
        obj.set("type", JsValue::String(ty.to_string()));
    }
    event
}

/// Call every `kind` listener (registered via
/// `addEventListener`) plus, for `message`, an `onmessage`
/// property set on the worker global. Listeners run as jobs;
/// the caller pumps microtasks afterwards.
fn worker_global(interp: &Interpreter) -> JsValue {
    interp
        .global_value("globalThis")
        .unwrap_or(JsValue::Undefined)
}

fn enqueue_listeners(interp: &mut Interpreter, kind: &str, event: &JsValue) {
    let global = worker_global(interp);
    let mut callbacks = interp.host_listeners_for(kind);
    if kind == "message" {
        if let Ok(handler) = interp.get_property(&global, "onmessage") {
            if interp.is_callable(&handler) {
                callbacks.insert(0, handler);
            }
        }
    }
    for callback in callbacks {
        interp.enqueue_job(Job::Call {
            func: callback,
            this: global.clone(),
            args: vec![event.clone()],
        });
    }
}

fn dispatch_message(interp: &mut Interpreter, value: &PortableValue) -> Result<(), String> {
    let event = make_event(interp, "message");
    if let Some(obj) = event.as_object() {
        obj.set("data", from_portable(interp, value));
    }
    enqueue_listeners(interp, "message", &event);
    interp.drain_microtasks().map_err(|err| err.to_string())
}

fn dispatch_lifecycle(
    interp: &mut Interpreter,
    kind: &str,
    timeout: Duration,
) -> Result<(), String> {
    let event = make_event(interp, kind);
    enqueue_listeners(interp, kind, &event);
    // Pump until idle — microtasks drained and no timer due
    // — or the deadline passes. A merely scheduled future
    // timer (e.g. an interval installed by the handler) is
    // NOT pending work: waiting for it would hang forever.
    // The deadline bounds the thread-side loop itself, so a
    // stuck lifecycle can neither hang the host's reply wait
    // nor block the command channel past `timeout`.
    let deadline = Instant::now() + timeout;
    loop {
        interp.pump_events().map_err(|err| err.to_string())?;
        let due_timer = interp.next_timer_in().is_some_and(|wait| wait.is_zero());
        if !interp.has_pending_microtasks() && !due_timer {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(format!("lifecycle event {kind:?} timed out"));
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn handle_fetch(
    interp: &mut Interpreter,
    url: &str,
    method: &str,
    timeout: Duration,
) -> FetchOutcome {
    if interp.host_listeners_for("fetch").is_empty() {
        return FetchOutcome::PassThrough;
    }
    interp.sw_pending_response = None;
    let event = interp.create_object("FetchEvent", None);
    if let Some(obj) = event.as_object() {
        obj.set("type", JsValue::String("fetch".to_string()));
        obj.set("isReload", JsValue::Bool(false));
    }
    let request = interp.create_object("Request", None);
    if let Some(obj) = request.as_object() {
        obj.set("url", JsValue::String(url.to_string()));
        obj.set("method", JsValue::String(method.to_string()));
    }
    if let Some(obj) = event.as_object() {
        obj.set("request", request);
        let respond_with = interp.make_native("respondWith", 1, |interp, _this, args, _is_new| {
            interp.sw_pending_response = Some(crate::vm::interpreter::first_arg(&args));
            Ok(JsValue::Undefined)
        });
        obj.set("respondWith", respond_with);
    }
    enqueue_listeners(interp, "fetch", &event);
    let deadline = Instant::now() + timeout;
    loop {
        if let Err(err) = interp.pump_events() {
            return FetchOutcome::Failed(err.to_string());
        }
        if let Some(promise) = interp.sw_pending_response.clone() {
            match settled_promise_value(&promise) {
                Some((true, value)) => {
                    interp.sw_pending_response = None;
                    return match extract_response(interp, &value) {
                        Ok((status, body)) => FetchOutcome::Responded { status, body },
                        Err(message) => FetchOutcome::Failed(message),
                    };
                }
                Some((false, reason)) => {
                    interp.sw_pending_response = None;
                    let reason_text = interp
                        .to_js_string(&reason)
                        .unwrap_or_else(|_| "fetch handler rejected".to_string());
                    return FetchOutcome::Failed(reason_text);
                }
                None => {
                    // `respondWith` accepts a Response directly
                    // as well as a Promise<Response> (WebIDL
                    // union); a non-promise value settles now.
                    if !is_promise(&promise) {
                        interp.sw_pending_response = None;
                        return match extract_response(interp, &promise) {
                            Ok((status, body)) => FetchOutcome::Responded { status, body },
                            Err(message) => FetchOutcome::Failed(message),
                        };
                    }
                }
            }
        }
        if Instant::now() >= deadline {
            interp.sw_pending_response = None;
            return FetchOutcome::Failed("service worker fetch timed out".to_string());
        }
        if interp.sw_pending_response.is_none() && !interp.has_pending_work() {
            return FetchOutcome::PassThrough;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn extract_response(interp: &mut Interpreter, value: &JsValue) -> Result<(u16, String), String> {
    let status_value = interp.get_property(value, "status").map_err(flow_text)?;
    let body_value = interp.get_property(value, "body").map_err(flow_text)?;
    let status = interp.to_number_value(&status_value).map_err(flow_text)?;
    let body = match &body_value {
        JsValue::String(text) => text.clone(),
        JsValue::Undefined | JsValue::Null => String::new(),
        other => interp.to_js_string(other).map_err(flow_text)?,
    };
    if !(0.0..=65535.0).contains(&status) {
        return Err(format!("invalid response status {status}"));
    }
    Ok((status as u16, body))
}

/// Build a `Response`-shaped object (`status`/`body` props
/// plus the `__spiral_response` marker) in this interpreter.
pub(crate) fn make_response_object(interp: &mut Interpreter, status: u16, body: &str) -> JsValue {
    let response = interp.create_object("Response", None);
    if let Some(obj) = response.as_object() {
        obj.set("status", JsValue::Number(f64::from(status)));
        obj.set("body", JsValue::String(body.to_string()));
        obj.set("__spiral_response", JsValue::Bool(true));
        let body_text = body.to_string();
        let text_fn = interp.make_native("text", 0, move |interp, _this, _args, _is_new| {
            let promise = create_promise(interp);
            resolve_promise(interp, &promise, JsValue::String(body_text.clone()));
            Ok(promise)
        });
        obj.set("text", text_fn);
    }
    response
}

fn install_worker_globals(
    interp: &mut Interpreter,
    kind: WorkerScopeKind,
    out: &Sender<WorkerMessage>,
    resolver: ScriptResolver,
) {
    interp.script_resolver = Some(resolver.clone());
    let global = worker_global(interp);
    interp.define_global("self", global.clone());

    let out_for_post = out.clone();
    let post_message = interp.make_native("postMessage", 1, move |interp, _this, args, _is_new| {
        let value = first_arg(&args);
        let portable = to_portable(interp, &value)?;
        let _ = out_for_post.send(WorkerMessage::Message(portable));
        Ok(JsValue::Undefined)
    });
    interp.define_global("postMessage", post_message);

    let add_listener = interp.make_native("addEventListener", 2, |interp, _this, args, _is_new| {
        let ty = interp.to_js_string(&first_arg(&args))?;
        let callback = args.get(1).cloned().unwrap_or(JsValue::Undefined);
        if !interp.is_callable(&callback) {
            return Err(FlowError::Engine(VortexError::TypeError(
                "addEventListener callback is not a function".to_string(),
            )));
        }
        interp.add_host_listener(ty, callback);
        Ok(JsValue::Undefined)
    });
    interp.define_global("addEventListener", add_listener);

    let resolver_for_import = resolver.clone();
    let import_scripts =
        interp.make_native("importScripts", 1, move |interp, _this, args, _is_new| {
            for arg in &args {
                let url = interp.to_js_string(arg)?;
                let (status, source) = resolver_for_import(&url).map_err(|message| {
                    FlowError::Engine(VortexError::TypeError(format!(
                        "importScripts failed for {url}: {message}"
                    )))
                })?;
                if status >= 400 {
                    return Err(FlowError::Engine(VortexError::TypeError(format!(
                        "importScripts {url} returned HTTP {status}"
                    ))));
                }
                let tokens = lexer::lex(&source);
                let program = parser::parse(&tokens).map_err(FlowError::Engine)?;
                interp.run(&program).map_err(FlowError::Engine)?;
            }
            Ok(JsValue::Undefined)
        });
    interp.define_global("importScripts", import_scripts);

    let close = interp.make_native("close", 0, |interp, _this, _args, _is_new| {
        interp.worker_closed = true;
        Ok(JsValue::Undefined)
    });
    interp.define_global("close", close);

    // Worker `fetch()` (both scopes): resolves via the
    // resolver with a Response object; transport failures
    // reject. Status for resolver-fetched bodies is the
    // resolver's own status (browser-supplied clients report
    // the real one).
    let resolver_for_fetch = resolver.clone();
    let fetch_fn = interp.make_native("fetch", 1, move |interp, _this, args, _is_new| {
        let url = match first_arg(&args) {
            JsValue::String(text) => text,
            other => interp
                .get_property(&other, "url")
                .and_then(|value| interp.to_js_string(&value))?,
        };
        let promise = create_promise(interp);
        match resolver_for_fetch(&url) {
            Ok((status, body)) => {
                let response = make_response_object(interp, status, &body);
                resolve_promise(interp, &promise, response);
            }
            Err(message) => {
                let error = interp.make_error("TypeError", message);
                reject_promise(interp, &promise, &error);
            }
        }
        Ok(promise)
    });
    interp.define_global("fetch", fetch_fn);

    if kind == WorkerScopeKind::Service {
        let response_ctor = interp.make_native("Response", 2, |interp, _this, args, is_new| {
            if !is_new {
                return Err(FlowError::Engine(VortexError::TypeError(
                    "Response constructor requires 'new'".to_string(),
                )));
            }
            let body = match args.first() {
                Some(JsValue::String(text)) => text.clone(),
                _ => String::new(),
            };
            let mut status = 200u16;
            if let Some(init) = args.get(1) {
                if let Ok(status_value) = interp.get_property(init, "status") {
                    if let Ok(number) = interp.to_number_value(&status_value) {
                        if (0.0..=65535.0).contains(&number) {
                            status = number as u16;
                        }
                    }
                }
            }
            Ok(make_response_object(interp, status, &body))
        });
        interp.define_global("Response", response_ctor);

        let settled = interp.make_native("skipWaiting", 0, |interp, _this, _args, _is_new| {
            let promise = create_promise(interp);
            resolve_promise(interp, &promise, JsValue::Undefined);
            Ok(promise)
        });
        interp.define_global("skipWaiting", settled);

        let clients = interp.create_object("Clients", None);
        if let Some(obj) = clients.as_object() {
            let claim = interp.make_native("claim", 0, |interp, _this, _args, _is_new| {
                let promise = create_promise(interp);
                resolve_promise(interp, &promise, JsValue::Undefined);
                Ok(promise)
            });
            obj.set("claim", claim);
        }
        interp.define_global("clients", clients);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn map_resolver(map: HashMap<&'static str, (u16, &'static str)>) -> ScriptResolver {
        Arc::new(move |url: &str| match map.get(url) {
            Some((status, body)) => Ok((*status, body.to_string())),
            None => Err(format!("no fixture for {url}")),
        })
    }

    fn no_resolver() -> ScriptResolver {
        Arc::new(|url: &str| Err(format!("no resolver fixture for {url}")))
    }

    #[test]
    fn portable_round_trip_through_values() {
        let mut interp = Interpreter::new();
        let program = parser::parse(&lexer::lex("({a: 1, b: [true, 'x', null], c: {d: 2.5}})"))
            .expect("parse");
        let value = interp.run(&program).expect("run");
        let portable = to_portable(&mut interp, &value).expect("portable");
        let rebuilt = from_portable(&interp, &portable);
        assert_eq!(
            rebuilt.as_object().and_then(|o| o.get("a")),
            Some(JsValue::Number(1.0))
        );
    }

    #[test]
    fn portable_rejects_functions_promises_and_cycles() {
        let mut interp = Interpreter::new();
        for source in ["(() => 1)", "Promise.resolve(1)"] {
            let program = parser::parse(&lexer::lex(source)).expect("parse");
            let value = interp.run(&program).expect("run");
            assert!(to_portable(&mut interp, &value).is_err(), "{source}");
        }
        let program = parser::parse(&lexer::lex("const o = {}; o.self = o; o")).expect("parse");
        let value = interp.run(&program).expect("run");
        assert!(to_portable(&mut interp, &value).is_err(), "cycle");
    }

    #[test]
    fn echo_worker_round_trips_messages() {
        let host = WorkerHost::spawn(
            "self.onmessage = (e) => postMessage({echo: e.data});".to_string(),
            no_resolver(),
            WorkerScopeKind::Dedicated,
        )
        .expect("spawn");
        host.post_message(PortableValue::String("hello".to_string()))
            .expect("post");
        let message = host
            .recv_message_timeout(Duration::from_secs(5))
            .expect("reply");
        assert_eq!(
            message,
            WorkerMessage::Message(PortableValue::Object(vec![(
                "echo".to_string(),
                PortableValue::String("hello".to_string())
            )]))
        );
        host.shutdown();
    }

    #[test]
    fn worker_timers_and_import_scripts_run() {
        let mut map = HashMap::new();
        map.insert("lib.js", (200, "globalThis.__lib = 40;"));
        let host = WorkerHost::spawn(
            "importScripts('lib.js'); \
             setTimeout(() => postMessage(globalThis.__lib + 2), 5);"
                .to_string(),
            map_resolver(map),
            WorkerScopeKind::Dedicated,
        )
        .expect("spawn");
        let message = host
            .recv_message_timeout(Duration::from_secs(5))
            .expect("timer reply");
        assert_eq!(message, WorkerMessage::Message(PortableValue::Number(42.0)));
        host.shutdown();
    }

    #[test]
    fn worker_close_terminates() {
        let host = WorkerHost::spawn(
            "postMessage('bye'); close();".to_string(),
            no_resolver(),
            WorkerScopeKind::Dedicated,
        )
        .expect("spawn");
        let first = host
            .recv_message_timeout(Duration::from_secs(5))
            .expect("bye");
        assert_eq!(
            first,
            WorkerMessage::Message(PortableValue::String("bye".to_string()))
        );
        // Terminated follows (possibly after the thread joins).
        let mut seen_terminated = matches!(first, WorkerMessage::Terminated);
        for _ in 0..50 {
            if seen_terminated {
                break;
            }
            match host.recv_message_timeout(Duration::from_millis(100)) {
                Some(WorkerMessage::Terminated) => seen_terminated = true,
                Some(_) => {}
                None => break,
            }
        }
        assert!(seen_terminated, "worker should terminate after close()");
        host.shutdown();
    }

    #[test]
    fn dropping_host_with_pending_interval_does_not_hang() {
        // Drop detaches rather than joining (round-1 review):
        // a worker with a repeating timer must not block the
        // dropping thread.
        let host = WorkerHost::spawn(
            "setInterval(() => {}, 5);".to_string(),
            no_resolver(),
            WorkerScopeKind::Dedicated,
        )
        .expect("spawn");
        let started = Instant::now();
        drop(host);
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "drop hung: {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn lifecycle_dispatch_with_interval_completes() {
        let host = WorkerHost::spawn(
            "self.addEventListener('install', () => { setInterval(() => {}, 5); });".to_string(),
            no_resolver(),
            WorkerScopeKind::Service,
        )
        .expect("spawn");
        host.dispatch_lifecycle("install", Duration::from_secs(5))
            .expect("lifecycle completes despite pending interval");
        host.shutdown();
    }

    #[test]
    fn service_worker_fetch_responds_and_passes_through() {
        let host = WorkerHost::spawn(
            "self.addEventListener('fetch', (e) => { \
                 if (e.request.url.includes('svc')) { \
                   e.respondWith(new Response('from-sw', {status: 201})); \
                 } \
             });"
            .to_string(),
            no_resolver(),
            WorkerScopeKind::Service,
        )
        .expect("spawn");
        let outcome = host
            .dispatch_fetch(
                "https://example.test/svc/page",
                "GET",
                Duration::from_secs(5),
            )
            .expect("dispatch");
        assert_eq!(
            outcome,
            FetchOutcome::Responded {
                status: 201,
                body: "from-sw".to_string()
            }
        );
        let passthrough = host
            .dispatch_fetch("https://example.test/other", "GET", Duration::from_secs(5))
            .expect("dispatch 2");
        assert_eq!(passthrough, FetchOutcome::PassThrough);
        host.shutdown();
    }
}
