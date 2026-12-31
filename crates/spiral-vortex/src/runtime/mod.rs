//! Vortex runtime — the main entry point for executing JavaScript.
//!
//! A `Vortex` instance owns:
//! - An `Interpreter` (Phase 1) or `Vm` (Phase 2+).
//! - A `VortexHeap` (origin-tagged GC-managed object store).
//! - An event loop (microtask queue, macrotask queue).
//! - A console output buffer.
//!
//! Callers interact with Vortex through this struct; the internals
//! (interpreter vs VM, GC strategy) are implementation details.

use crate::error::{VortexError, VortexResult};
use crate::gc::VortexHeap;
use crate::lexer;
use crate::parser;
use crate::value::JsValue;
use crate::vm::interpreter::Interpreter;
use std::rc::Rc;

/// The live page DOM handles installed by
/// [`Vortex::attach_page_dom`]: the shared arena, the
/// listener registry, and the identity cache for live node
/// wrappers, so host-side lookups resolve through the same
/// wrappers script code sees.
struct PageLookup {
    dom: crate::dom_bindings::PageDom,
    listeners: crate::dom_bindings::PageListeners,
    cache: crate::dom_bindings::PageNodeCache,
}

/// The Vortex JavaScript runtime.
pub struct Vortex {
    /// The tree-walking interpreter (Phase 1).
    /// Replaced by a bytecode VM in Phase 2.
    interpreter: Interpreter,
    /// GC heap (Phase 1: per-origin mark-sweep).
    heap: VortexHeap,
    /// Whether the runtime has been initialized.
    initialized: bool,
    /// The live page DOM attached to this runtime, if any.
    page_lookup: Option<PageLookup>,
}

impl Vortex {
    /// Create a new Vortex runtime.
    pub fn new() -> Self {
        Self {
            interpreter: Interpreter::new(),
            heap: VortexHeap::new(),
            initialized: false,
            page_lookup: None,
        }
    }

    /// Initialize the runtime (register builtins, etc.).
    pub fn init(&mut self) -> VortexResult<()> {
        // Phase 2: register global builtins (Object, Array, Math, JSON, etc.)
        self.initialized = true;
        log::info!("Vortex runtime initialized");
        Ok(())
    }

    /// Execute a JavaScript source string and return the result.
    pub fn execute(&mut self, source: &str) -> VortexResult<JsValue> {
        if !self.initialized {
            self.init()?;
        }
        let tokens = lexer::lex(source);
        let program = parser::parse(&tokens)?;
        self.interpreter.run(&program)
    }

    /// Execute a JavaScript source string and return console output.
    pub fn execute_with_console(&mut self, source: &str) -> VortexResult<Vec<String>> {
        self.execute(source)?;
        Ok(std::mem::take(&mut self.interpreter.console_out))
    }

    /// Attach the live page DOM (M3-24): install the
    /// `document`/`window` globals whose methods read and
    /// mutate `dom` (shared with the host, which re-renders
    /// from it after scripts run), registering event
    /// listeners into `listeners`. Returns the `(document,
    /// window)` JS values for host event dispatch.
    pub fn attach_page_dom(
        &mut self,
        dom: crate::dom_bindings::PageDom,
        listeners: crate::dom_bindings::PageListeners,
    ) -> (JsValue, JsValue) {
        let (document, window, cache) = crate::dom_bindings::install_page_dom(
            &mut self.interpreter,
            Rc::clone(&dom),
            Rc::clone(&listeners),
        );
        self.page_lookup = Some(PageLookup {
            dom,
            listeners,
            cache,
        });
        (document, window)
    }

    /// The live JS wrapper for arena node `id` on the attached
    /// page DOM: the same identity-cached object the page
    /// bindings return to script lookups, built on first use.
    /// `None` when no page DOM is attached, for unknown ids,
    /// and for the document root.
    pub fn live_node(&mut self, id: spiral_dom::NodeId) -> Option<JsValue> {
        let lookup = self.page_lookup.as_ref()?;
        crate::dom_bindings::live_node_value(
            &mut self.interpreter,
            &lookup.dom,
            &lookup.listeners,
            &lookup.cache,
            id,
        )
    }

    /// Attach the page storage globals (M3-10): install
    /// `localStorage`, `sessionStorage`, `indexedDB`, and
    /// `navigator.storage` on top of `backend`. The renderer
    /// supplies a browser-mediated backend; the engine itself
    /// owns only value/key conversion and the script surface.
    pub fn attach_page_storage(
        &mut self,
        backend: std::rc::Rc<dyn crate::builtins::storage::StorageBackend>,
    ) {
        crate::builtins::storage::install(&mut self.interpreter, backend);
    }

    /// Attach the page-network surface (M3-90): install the
    /// `fetch`/`WebSocket`/`Response`/`Headers` globals
    /// whose natives enqueue work into `queue` (shared with
    /// the host, which executes it outside the interpreter)
    /// and resolve relative URLs against `base_url` (the
    /// document URL).
    pub fn attach_page_network(
        &mut self,
        queue: crate::builtins::fetch::PageNetworkQueue,
        base_url: &str,
    ) {
        crate::builtins::fetch::install(&mut self.interpreter, queue, base_url);
    }

    /// Build the JS `Response` value for one completed page
    /// fetch (M3-90, host side): the host executes the
    /// queued request and settles the fetch Promise with
    /// this value through the stored resolving functions.
    pub fn create_fetch_response(
        &mut self,
        data: crate::builtins::fetch::FetchResponseData,
    ) -> JsValue {
        crate::builtins::fetch::create_response_value(&mut self.interpreter, data)
    }

    /// A `TypeError` JS value (M3-90, host side): the reason
    /// a failed page fetch rejects its Promise with.
    pub fn fetch_type_error(&self, message: &str) -> JsValue {
        self.interpreter
            .make_error("TypeError", message.to_string())
    }

    /// Deliver one WebSocket lifecycle event to a socket
    /// object (M3-90, host side): updates `readyState` and
    /// invokes the `on*` handler plus matching
    /// `addEventListener` listeners. The first handler
    /// failure surfaces after all handlers ran.
    pub fn deliver_websocket_event(
        &mut self,
        queue: &crate::builtins::fetch::PageNetworkQueue,
        socket: &JsValue,
        event: crate::builtins::fetch::WebSocketEvent,
    ) -> VortexResult<usize> {
        crate::builtins::fetch::deliver_event(&mut self.interpreter, queue, socket, event)
            .map_err(|err| self.interpreter.flow_to_engine_error(err))
    }

    /// Fire due timers and drain microtasks (event-loop pump
    /// for hosts that drive the runtime incrementally, e.g.
    /// the renderer's page-script lifecycle). Returns how
    /// many timer callbacks ran.
    pub fn pump(&mut self) -> VortexResult<usize> {
        self.interpreter.pump_events()
    }

    /// Time until the earliest pending timer deadline, if
    /// any (hosts sleep up to it between pumps).
    pub fn next_timer_in(&self) -> Option<std::time::Duration> {
        self.interpreter.next_timer_in()
    }

    /// Set (or clear, with `None`) the host deadline for
    /// timer pumping (review round 1): every pump — the one
    /// inside `execute` included — stops between firings
    /// once past it, bounding self-rescheduling timers to
    /// the host's budget.
    pub fn set_timer_deadline(&mut self, deadline: Option<std::time::Instant>) {
        self.interpreter.set_pump_deadline(deadline);
    }

    /// Set (or clear, with `None`) the host deadline for
    /// script execution (M3-45): tight loops abort with a
    /// non-catchable internal error once past it.
    pub fn set_execution_deadline(&mut self, deadline: Option<std::time::Instant>) {
        self.interpreter.set_exec_deadline(deadline);
    }

    /// Parse an ES module's static `import` / `export * from`
    /// specifiers so the host can fetch the module graph.
    pub fn parse_module_imports(source: &str) -> VortexResult<Vec<String>> {
        let tokens = lexer::lex(source);
        let program = parser::parse_module(&tokens)?;
        let mut specs = Vec::new();
        for stmt in &program.body {
            match &stmt.kind {
                crate::ast::stmt::StmtKind::Import { source, .. } => specs.push(source.clone()),
                crate::ast::stmt::StmtKind::Export {
                    declaration: crate::ast::stmt::ExportDeclaration::AllFrom(source),
                } => specs.push(source.clone()),
                _ => {}
            }
        }
        Ok(specs)
    }

    /// Evaluate an ES module identified by `module_url`,
    /// resolving its static imports via `resolve`.
    pub fn execute_module(
        &mut self,
        module_url: &str,
        source: &str,
        resolve: &dyn Fn(&str) -> Option<String>,
    ) -> VortexResult<()> {
        if !self.initialized {
            self.init()?;
        }
        let tokens = lexer::lex(source);
        let program = parser::parse_module(&tokens)?;
        let _ = self.interpreter.run_module(module_url, &program, resolve)?;
        Ok(())
    }

    /// Set the CSP `'unsafe-eval'` verdict for this realm
    /// (M3-24): when false, `new Function` refuses to build
    /// code. Untrusted-page hosts pass the document
    /// policies' answer; the default allows (no policy).
    pub fn set_eval_allowed(&mut self, allowed: bool) {
        self.interpreter.set_eval_allowed(allowed);
    }

    /// Call a JS function value from the host (event-listener
    /// dispatch, M3-24). A thrown JS value surfaces as a
    /// `TypeError` carrying its debug form, matching the
    /// `execute` error channel.
    pub fn call_value(
        &mut self,
        func: JsValue,
        this_arg: JsValue,
        args: Vec<JsValue>,
    ) -> VortexResult<JsValue> {
        self.interpreter
            .call_value(func, this_arg, args)
            .map_err(|err| match err {
                crate::vm::interpreter::FlowError::Engine(engine) => engine,
                crate::vm::interpreter::FlowError::Throw(value) => {
                    VortexError::TypeError(format!("uncaught exception: {value:?}"))
                }
                crate::vm::interpreter::FlowError::Suspend { .. } => VortexError::TypeError(
                    "suspended execution cannot be driven by the host".to_string(),
                ),
            })
    }

    /// Get the total number of live GC-managed objects across all origins.
    pub fn gc_live_count(&self) -> usize {
        self.heap.total_live_count()
    }

    /// Borrow the heap for read-only operations.
    pub fn heap(&self) -> &VortexHeap {
        &self.heap
    }

    /// Borrow the heap mutably.
    pub fn heap_mut(&mut self) -> &mut VortexHeap {
        &mut self.heap
    }
}

impl Default for Vortex {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_execute_basic() {
        let mut vortex = Vortex::new();
        let result = vortex.execute("1 + 2").unwrap();
        assert!(matches!(result, JsValue::Number(n) if n == 3.0));
    }

    #[test]
    fn test_execute_console() {
        let mut vortex = Vortex::new();
        vortex.init().unwrap();
        let output = vortex
            .execute_with_console(r#"console.log("hello")"#)
            .unwrap();
        assert_eq!(output, vec!["hello"]);
    }

    #[test]
    fn test_execute_var() {
        let mut vortex = Vortex::new();
        let result = vortex.execute("var x = 10; x").unwrap();
        assert!(matches!(result, JsValue::Number(n) if n == 10.0));
    }

    // Timer tests brought across from PR #110 (M3-03) with
    // the timer implementation itself (M3-24).

    #[test]
    fn test_timers_fire_on_pump_and_clear_cancels() {
        let mut vortex = Vortex::new();
        vortex.init().unwrap();
        vortex
            .execute(
                "globalThis.__log = []; \
                 setTimeout((x) => { globalThis.__log.push('t' + x); }, 0, 'a'); \
                 const id = setTimeout(() => { globalThis.__log.push('never'); }, 0); \
                 clearTimeout(id); \
                 queueMicrotask(() => { globalThis.__log.push('micro'); });",
            )
            .unwrap();
        // run() already drained microtasks and due timers:
        // setTimeout(0) is due immediately.
        let cleared = vortex.execute("globalThis.__log.join(',')").unwrap();
        assert_eq!(cleared, JsValue::String("micro,ta".to_string()));
        // Delayed timer fires only via pump after its deadline.
        vortex
            .execute("setTimeout(() => { globalThis.__log.push('late'); }, 20);")
            .unwrap();
        assert_eq!(vortex.pump().unwrap(), 0, "not due yet");
        std::thread::sleep(std::time::Duration::from_millis(30));
        assert_eq!(vortex.pump().unwrap(), 1);
        let done = vortex.execute("globalThis.__log.join(',')").unwrap();
        assert_eq!(done, JsValue::String("micro,ta,late".to_string()));
    }

    #[test]
    fn test_eval_gate_blocks_function_ctor() {
        let mut vortex = Vortex::new();
        vortex.init().unwrap();
        vortex.set_eval_allowed(false);
        assert!(
            vortex.execute("new Function('return 1')").is_err(),
            "CSP without 'unsafe-eval' must block the Function constructor"
        );
        vortex.set_eval_allowed(true);
        assert!(vortex.execute("new Function('return 1')()").is_ok());
    }

    #[test]
    fn test_pump_deadline_bounds_self_rescheduling_timers() {
        // Review round 1: without a deadline this script's
        // execute() fires the callback up to the 10,000 cap
        // (minutes at this callback cost). With a 100ms
        // deadline it must stop between firings.
        let mut vortex = Vortex::new();
        vortex.init().unwrap();
        vortex.set_timer_deadline(Some(
            std::time::Instant::now() + std::time::Duration::from_millis(100),
        ));
        let started = std::time::Instant::now();
        vortex
            .execute(
                "globalThis.__n = 0; \
                 const f = () => { \
                     globalThis.__n += 1; \
                     let x = 0; \
                     for (let i = 0; i < 5000; i++) { x += i; } \
                     globalThis.__x = x; \
                     setTimeout(f, 0); \
                 }; \
                 setTimeout(f, 0);",
            )
            .unwrap();
        assert!(
            started.elapsed() < std::time::Duration::from_secs(5),
            "execute must return near the deadline, took {:?}",
            started.elapsed()
        );
        // Read with the deadline still set (now in the
        // past): this execute's own pump stops at once.
        // Clearing it first would let the read's pump run
        // the self-rescheduling timer to the firing cap.
        let n = match vortex.execute("globalThis.__n").unwrap() {
            JsValue::Number(n) => n,
            other => panic!("expected count, got {other:?}"),
        };
        assert!(
            (1.0..5000.0).contains(&n),
            "deadline should stop far below the 10,000 firing cap, got {n}"
        );
    }

    #[test]
    fn test_interval_repeats_until_cleared() {
        let mut vortex = Vortex::new();
        vortex.init().unwrap();
        vortex
            .execute(
                "globalThis.__n = 0; \
                 globalThis.__id = setInterval(() => { globalThis.__n += 1; }, 2);",
            )
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(15));
        vortex.pump().unwrap();
        let after = vortex.execute("globalThis.__n").unwrap();
        let count = match after {
            JsValue::Number(n) => n,
            other => panic!("expected count, got {other:?}"),
        };
        assert!(count >= 2.0, "interval should repeat, got {count}");
        vortex.execute("clearInterval(globalThis.__id);").unwrap();
        let before = match vortex.execute("globalThis.__n").unwrap() {
            JsValue::Number(n) => n,
            other => panic!("expected count, got {other:?}"),
        };
        std::thread::sleep(std::time::Duration::from_millis(10));
        vortex.pump().unwrap();
        let after_clear = match vortex.execute("globalThis.__n").unwrap() {
            JsValue::Number(n) => n,
            other => panic!("expected count, got {other:?}"),
        };
        assert_eq!(before, after_clear, "cleared interval must not fire again");
    }

    #[test]
    fn live_node_lookup_is_identity_cached_and_rootless() {
        let mut dom = spiral_dom::Dom::new();
        let app = dom.create_element("div");
        dom.set_attribute(app, "id", "app").unwrap();
        let body = dom.create_element("body");
        dom.append_child(body, app).unwrap();
        let html = dom.create_element("html");
        dom.append_child(html, body).unwrap();
        dom.append_child(dom.root, html).unwrap();
        let root = dom.root;
        let handle: crate::dom_bindings::PageDom = Rc::new(std::cell::RefCell::new(dom));
        let listeners = crate::dom_bindings::new_listener_registry();

        let mut unattached = Vortex::new();
        assert!(unattached.live_node(app).is_none());

        let mut vortex = Vortex::new();
        vortex.init().unwrap();
        vortex.attach_page_dom(Rc::clone(&handle), listeners);
        let first = vortex.live_node(app).expect("app wrapper");
        let second = vortex.live_node(app).expect("cached app wrapper");
        assert_eq!(first, second, "one cached wrapper per arena node");
        assert!(
            vortex.live_node(root).is_none(),
            "document root has no wrapper"
        );
        assert!(
            vortex.live_node(usize::MAX).is_none(),
            "unknown id has no wrapper"
        );
    }

    #[test]
    fn module_execution_and_runaway_execution_budget() {
        let mut vortex = Vortex::new();
        vortex.init().unwrap();
        let dep_src = "const secret = 99; export const base = 10; export default function add(x) { return base + x; }";
        let main_src = "import add, { base as b } from './dep.js'; import * as ns from './dep.js'; globalThis.modOut = add(b) + ns.base;";
        assert_eq!(
            Vortex::parse_module_imports(main_src).unwrap(),
            vec!["./dep.js".to_string(), "./dep.js".to_string()]
        );
        vortex
            .execute_module("https://example.test/dep.js", dep_src, &|_| None)
            .unwrap();
        vortex
            .execute_module("https://example.test/main.js", main_src, &|spec| {
                if spec == "./dep.js" {
                    Some("https://example.test/dep.js".to_string())
                } else {
                    None
                }
            })
            .unwrap();
        assert_eq!(
            vortex.execute("globalThis.modOut").unwrap(),
            JsValue::Number(30.0)
        );
        // Module top-level `const secret` does not leak to globalThis.
        assert_eq!(
            vortex.execute("typeof secret").unwrap(),
            JsValue::String("undefined".to_string())
        );

        // Runaway loop terminates cleanly even inside try/finally.
        vortex.set_execution_deadline(Some(
            std::time::Instant::now() + std::time::Duration::from_millis(30),
        ));
        let err = vortex
            .execute("try { while (true) {} } finally { while (true) {} }")
            .unwrap_err();
        assert!(matches!(err, VortexError::Internal(_)), "got {err:?}");
        vortex.set_execution_deadline(None);
    }
}
