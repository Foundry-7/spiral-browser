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

use crate::error::VortexResult;
use crate::gc::VortexHeap;
use crate::lexer;
use crate::parser;
use crate::value::JsValue;
use crate::vm::interpreter::Interpreter;

/// The Vortex JavaScript runtime.
pub struct Vortex {
    /// The tree-walking interpreter (Phase 1).
    /// Replaced by a bytecode VM in Phase 2.
    interpreter: Interpreter,
    /// GC heap (Phase 1: per-origin mark-sweep).
    heap: VortexHeap,
    /// Whether the runtime has been initialized.
    initialized: bool,
}

impl Vortex {
    /// Create a new Vortex runtime.
    pub fn new() -> Self {
        Self {
            interpreter: Interpreter::new(),
            heap: VortexHeap::new(),
            initialized: false,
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

    /// Fire due timers and drain microtasks (M3-03 event-loop
    /// pump for hosts that drive the runtime incrementally,
    /// e.g. workers). Returns how many timer callbacks ran.
    pub fn pump(&mut self) -> VortexResult<usize> {
        self.interpreter.pump_events()
    }

    /// Install (or clear, with `None`) the host hook behind
    /// `navigator.serviceWorker.register` (M3-03). The hook
    /// runs synchronously on the caller's thread and returns
    /// the registered scope; the browser process owns the
    /// fetching/registration it performs.
    pub fn set_service_worker_hook(&mut self, hook: Option<crate::worker::ServiceWorkerHook>) {
        self.interpreter.service_worker_hook = hook;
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
    fn test_execute_var() {
        let mut vortex = Vortex::new();
        let result = vortex.execute("var x = 10; x").unwrap();
        assert!(matches!(result, JsValue::Number(n) if n == 10.0));
    }
}
